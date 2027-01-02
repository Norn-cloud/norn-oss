pub(crate) mod v2_laws;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_checker::property_codec::{self, EncodedValue};
use norn_checker::{EffectiveCatalog, EffectiveProperty};
use norn_ir::Keyed as _;
use norn_ir::{ArtifactEnvelope, ObjectTypeDef, RuntimeValue};
use norn_kernel::counter_identity::{ParentCompatibility, TypeParent};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, PROPERTY_COLUMN_PREFIX, TYPE_COLUMN, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{LinkTable, ObjectTable, PropertyColumn, ValueEncoding};

use crate::engine::{SqlEngine, SqlRow, SqlValue, SqlValueRef, params, params_ref};
use crate::error::CellError;
use crate::model::Model;
use crate::store::EarlierMarkings;
use crate::system::{DEFINITION_VERSION, META, VERSIONS};

const PROPERTY_COLUMNS_KEY: &str = "property_columns";
pub(crate) const MAX_LAW_CHECKED_OBJECTS: u64 = 10_000;

pub(crate) fn upgrade_raw_property_columns<E: SqlEngine>(
    engine: &E,
    _: &Model,
) -> Result<(), CellError> {
    match engine.query_optional(
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"=?1"),
        params![PROPERTY_COLUMNS_KEY],
        |r| r.get::<String>(0),
    )? {
        Some(layout) if layout == PROPERTY_COLUMN_PREFIX => Ok(()),
        Some(layout) => Err(CellError::SchemaMismatch {
            expected: format!("{PROPERTY_COLUMNS_KEY} {PROPERTY_COLUMN_PREFIX}"),
            found: format!("{PROPERTY_COLUMNS_KEY} {layout}"),
        }),
        None => engine.execute(
            &format!("INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
            params![PROPERTY_COLUMNS_KEY, PROPERTY_COLUMN_PREFIX],
        ),
    }
}

pub(crate) struct MigrationPlan {
    pub(crate) candidate_catalog: Arc<EffectiveCatalog>,
    pub(crate) law_checked: u64,
}

pub(crate) struct InvariantScanCursor {
    pub(crate) world: String,
    pub(crate) id: String,
}

pub(crate) fn refused(reason: impl Into<String>) -> CellError {
    CellError::DefinitionMigrationRefused(reason.into())
}

fn table_has_rows<E: SqlEngine>(engine: &E, table: &str) -> Result<bool, CellError> {
    Ok(engine
        .query_optional(
            &format!("SELECT 1 FROM {} LIMIT 1", quote_identifier(table)),
            params![],
            |r| r.get::<i64>(0),
        )?
        .is_some())
}

pub(crate) fn installed_column_default<E: SqlEngine>(
    engine: &E,
    table: &str,
    column: &PropertyColumn,
) -> Result<Option<SqlValue>, CellError> {
    let name = column.column.as_deref().unwrap_or(OVERFLOW_COLUMN);
    let installed = engine.query_optional(
        "SELECT t.name, c.name, c.type, c.dflt_value \
         FROM main.sqlite_schema AS t JOIN pragma_table_info(t.name, 'main') AS c \
         WHERE t.type = 'table' AND t.name = ?1 AND c.name = ?2",
        params![table, name],
        |row| {
            Ok((
                row.get::<String>(0)?,
                row.get::<String>(1)?,
                row.get::<String>(2)?,
                row.get::<Option<String>>(3)?,
            ))
        },
    )?;
    let Some((stored_table, stored_column, stored_type, literal)) = installed else {
        return Ok(None);
    };
    if !crate::marking_evidence::same_migrated_column(
        table,
        name,
        is_numeric(column),
        &stored_table,
        &stored_column,
        &stored_type,
    ) {
        return Ok(None);
    }
    Ok(column_default(column, literal.as_deref()))
}

const fn is_numeric(column: &PropertyColumn) -> bool {
    column.column.is_some()
        && matches!(
            column.encoding,
            ValueEncoding::Integer | ValueEncoding::Boolean
        )
}

fn holds_link_fields<E: SqlEngine>(engine: &E, link: &LinkTable) -> Result<bool, CellError> {
    let mut expected: BTreeMap<&str, &PropertyColumn> = link
        .columns
        .iter()
        .filter_map(|column| Some((column.column.as_deref()?, column)))
        .keyed();
    let mut overflow = link.has_overflow;
    for row in engine.query(
        "SELECT t.name, c.name, c.type, c.\"notnull\" \
         FROM main.sqlite_schema AS t JOIN pragma_table_info(t.name, 'main') AS c \
         WHERE t.type = 'table' AND t.name = ?1",
        params![link.table.as_str()],
    )? {
        let row = SqlRow(row);
        let (stored_table, stored_column): (String, String) = (row.get(0)?, row.get(1)?);
        let (stored_type, required) = (row.get::<String>(2)?, row.get::<i64>(3)? != 0);
        overflow &= stored_column != OVERFLOW_COLUMN;
        let fits = match expected.remove(stored_column.as_str()) {
            Some(column) => {
                required != column.nullable
                    && crate::marking_evidence::same_migrated_column(
                        &link.table,
                        &stored_column,
                        is_numeric(column),
                        &stored_table,
                        &stored_column,
                        &stored_type,
                    )
            }
            None => !required || !stored_column.starts_with(PROPERTY_COLUMN_PREFIX),
        };
        if !fits {
            return Ok(false);
        }
    }
    Ok(expected.is_empty() && !overflow)
}

fn check_agg_rev_migration<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    let type_has_rows = |ty: &str| -> Result<bool, CellError> {
        let Some(table) = previous.schema().object_table(ty) else {
            return Ok(false);
        };
        table_has_rows(engine, &table.table)
    };
    if previous.derived_aggregates() != candidate.derived_aggregates() {
        for agg in previous
            .derived_aggregates()
            .iter()
            .filter(|p| !candidate.derived_aggregates().contains(p))
            .chain(
                candidate
                    .derived_aggregates()
                    .iter()
                    .filter(|n| !previous.derived_aggregates().contains(n)),
            )
        {
            if type_has_rows(agg.parent.as_str())? || type_has_rows(agg.from.as_str())? {
                return Err(refused(format!(
                    "cannot add, change, or remove derived aggregate `{}.{}` while `{}` or `{}` has stored rows",
                    agg.parent.as_str(),
                    agg.property.as_str(),
                    agg.parent.as_str(),
                    agg.from.as_str()
                )));
            }
        }
    }
    if previous.reversals() != candidate.reversals() {
        for spec in previous
            .reversals()
            .iter()
            .filter(|p| !candidate.reversals().contains(p))
            .chain(
                candidate
                    .reversals()
                    .iter()
                    .filter(|n| !previous.reversals().contains(n)),
            )
        {
            let parent_has_rows = match &spec.chain {
                Some(chain) => type_has_rows(chain.parent.as_str())?,
                None => false,
            };
            if type_has_rows(spec.event.as_str())? || parent_has_rows {
                return Err(refused(format!(
                    "cannot add, change, or remove reversal spec on `{}` while stored rows exist",
                    spec.event.as_str()
                )));
            }
        }
    }
    Ok(())
}

fn check_link_fields<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    for next in &candidate.schema().link_tables {
        let (source, link) = (next.source.as_str(), next.link.as_str());
        let Some(held) = previous.schema().link_table(source, link) else {
            continue;
        };
        let read_alike = |column: &PropertyColumn| {
            let mut held = held.columns.iter();
            held.any(|held| held.property == column.property && held.encoding == column.encoding)
        };
        let fits = held.columns == next.columns
            || holds_link_fields(engine, next)?
                && (next.columns.iter().all(read_alike) || !table_has_rows(engine, &next.table)?);
        if !fits {
            return Err(refused(format!(
                "cannot change the fields of link `{source}.{link}` after it was installed; keep their types and whether they may be empty, or add a new link with the fields you need"
            )));
        }
    }
    Ok(())
}

pub(crate) fn column_default(column: &PropertyColumn, literal: Option<&str>) -> Option<SqlValue> {
    let Some(text) = literal else {
        return Some(SqlValue::Null);
    };
    column.column.as_ref()?;
    match column.encoding {
        ValueEncoding::Boolean => match text {
            "0" => Some(SqlValue::Integer(0)),
            "1" => Some(SqlValue::Integer(1)),
            _ => None,
        },
        ValueEncoding::Integer => text
            .parse::<i64>()
            .ok()
            .filter(|value| value.to_string() == text)
            .map(SqlValue::Integer),
        ValueEncoding::Text | ValueEncoding::Json | ValueEncoding::Decimal => text
            .strip_prefix('\'')
            .and_then(|quoted| quoted.strip_suffix('\''))
            .map(|body| body.replace("''", "'"))
            .filter(|body| text_literal(body).is_some_and(|written| written == text))
            .map(SqlValue::Text),
    }
}

pub(crate) fn text_literal(text: &str) -> Option<String> {
    (!text.contains('\0')).then(|| format!("'{}'", text.replace('\'', "''")))
}

pub(crate) fn migration_default(
    prop: &EffectiveProperty,
) -> Result<Option<RuntimeValue>, CellError> {
    let Some(literal) = prop.default() else {
        return Ok(None);
    };
    let value = prop
        .runtime_default_literal(&literal.0)
        .map_err(CellError::Value)?;
    prop.check_runtime_value(&value)
        .map_err(|_invalid| refused(format!("invalid default for `{}`", prop.id.as_str())))?;
    Ok(Some(prop.canonical_runtime_value(&value)))
}

fn sql_default_literal(
    prop: &EffectiveProperty,
    column: &PropertyColumn,
) -> Result<Option<String>, CellError> {
    let Some(value) = migration_default(prop)? else {
        return Ok(None);
    };
    let encoded = property_codec::encode(column.kind, &value).map_err(|_codec_error| {
        refused(format!("unencodable default for `{}`", prop.id.as_str()))
    })?;
    let literal = match encoded {
        EncodedValue::Integer(value) => Some(value.to_string()),
        EncodedValue::Text(text) => text_literal(&text),
        EncodedValue::Null => None,
    };
    literal
        .map(Some)
        .ok_or_else(|| refused(format!("invalid SQL default for `{}`", prop.id.as_str())))
}

pub(crate) trait AddedDefaults {
    fn literal(
        &self,
        field: (&ObjectTable, &PropertyColumn, &EffectiveProperty),
        candidate: &Model,
        defined: Option<String>,
        has_rows: &dyn Fn() -> Result<bool, CellError>,
    ) -> Result<Option<String>, CellError>;
}

#[derive(Debug)]
pub(crate) struct AsDefined;

impl AddedDefaults for AsDefined {
    fn literal(
        &self,
        _: (&ObjectTable, &PropertyColumn, &EffectiveProperty),
        _: &Model,
        defined: Option<String>,
        _: &dyn Fn() -> Result<bool, CellError>,
    ) -> Result<Option<String>, CellError> {
        Ok(defined)
    }
}

#[derive(Clone, Copy)]
enum ColumnPass<'a> {
    Preflight(&'a Model),
    Repeated,
    Apply(&'a Model, &'a dyn AddedDefaults),
}

fn missing_required(ty: &str, name: &str) -> CellError {
    refused(format!(
        "cannot require property `{ty}.{name}` while stored rows lack a valid value"
    ))
}

fn check_tightened_properties<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    ty: &str,
    required: &[(&EffectiveProperty, &EffectiveProperty)],
) -> Result<(), CellError> {
    let root = previous
        .tables(ty)?
        .first()
        .copied()
        .ok_or_else(|| CellError::UnknownObjectType(ty.to_owned()))?;
    let types: Vec<_> = previous
        .object_types()
        .filter(|t| previous.is_a(t.name.as_str(), ty))
        .map(|t| t.name.as_str().to_owned())
        .collect();
    let reader = crate::read::HostReader::new(engine, previous);
    let mut cursor = None;
    loop {
        let rows = query_invariant_object_page(engine, &root.table, &types, cursor.as_ref(), 500)?;
        if rows.is_empty() {
            return Ok(());
        }
        for values in rows {
            let row = crate::engine::SqlRow(values);
            let world: String = row.get(0)?;
            let id: String = row.get(1)?;
            let record = reader
                .object(&world, ty, &id)?
                .ok_or_else(|| refused(format!("cannot resolve stored row of `{ty}`")))?;
            for &(before, property) in required {
                let name = property.id.as_str();
                if record.values.get(name).is_none_or(|value| {
                    value.is_null() || property.check_runtime_value_from(before, value).is_err()
                }) {
                    return Err(missing_required(ty, name));
                }
            }
            cursor = Some(InvariantScanCursor { world, id });
        }
    }
}

fn check_or_apply_columns(
    engine: &impl SqlEngine,
    target: &ObjectTable,
    prev_cols: &[PropertyColumn],
    props: &[EffectiveProperty],
    pass: ColumnPass<'_>,
) -> Result<(), CellError> {
    let table = &target.table;
    let prev_map: BTreeMap<&str, &PropertyColumn> =
        prev_cols.iter().map(|c| (c.property.as_str(), c)).keyed();
    let ty = target.object_type.as_str();
    let mut tightened = Vec::new();
    for next in &target.columns {
        let name = next.property.as_str();
        if let Some(prev) = prev_map.get(name) {
            if prev.encoding != next.encoding || prev.column != next.column {
                return Err(refused(format!(
                    "incompatible column change on `{table}.{}`",
                    next.property.as_str()
                )));
            }
            if let ColumnPass::Preflight(previous) = pass {
                let was = previous
                    .query_contract(ty)?
                    .property(name)
                    .is_some_and(|property| property.personal.is_some());
                let is = props
                    .iter()
                    .any(|property| property.id == next.property && property.personal.is_some());
                if was != is && table_has_rows(engine, table)? {
                    return Err(refused(format!(
                        "cannot change whether `{ty}.{name}` is personal while rows exist"
                    )));
                }
            }
            if prev.nullable
                && !next.nullable
                && let ColumnPass::Preflight(previous) = pass
            {
                let before = previous
                    .query_contract(ty)?
                    .property(name)
                    .ok_or_else(|| missing_required(ty, name))?;
                let property = props
                    .iter()
                    .find(|p| p.id == next.property)
                    .ok_or_else(|| missing_required(ty, name))?;
                tightened.push((before, property));
            }
            continue;
        }
        let physical = next.column.as_deref();
        let property = physical.and_then(|_| props.iter().find(|p| p.id == next.property));
        let mut default = property
            .map(|p| sql_default_literal(p, next))
            .transpose()?
            .flatten();
        #[cfg(all(test, feature = "native"))]
        if crate::test_door::earlier_column_defaults() {
            default = property.and_then(|p| crate::added_fields::earlier_literal(p, next.encoding));
        }
        if matches!(pass, ColumnPass::Preflight(_))
            && !next.nullable
            && default.is_none()
            && table_has_rows(engine, table)?
        {
            return Err(missing_required(ty, name));
        }
        if let (ColumnPass::Apply(candidate, added), Some(column_name)) = (pass, physical) {
            if let Some(property) = property {
                default = added.literal((target, next, property), candidate, default, &|| {
                    table_has_rows(engine, table)
                })?;
            }
            let mut ddl = format!(
                "ALTER TABLE {} ADD COLUMN {} {}",
                quote_identifier(table),
                quote_identifier(column_name),
                next.encoding.sql_type()
            );
            if let Some(lit) = default {
                ddl.push_str(" DEFAULT ");
                ddl.push_str(&lit);
            }
            engine.execute_batch(&ddl)?;
        }
    }
    if let ColumnPass::Preflight(previous) = pass
        && !tightened.is_empty()
    {
        check_tightened_properties(engine, previous, ty, &tightened)?;
    }
    Ok(())
}

fn parent_label(parent: Option<&str>) -> &str {
    parent.unwrap_or("<root>")
}

fn type_parents(model: &Model) -> Vec<TypeParent<'_>> {
    model
        .object_types()
        .map(|def| {
            (
                def.name.as_str(),
                def.extends.as_ref().map(norn_ir::ObjectTypeName::as_str),
            )
        })
        .collect()
}

fn check_surviving_lineage(previous: &Model, candidate: &Model) -> Result<(), CellError> {
    let prev_parents = type_parents(previous);
    let cand_parents = type_parents(candidate);
    match norn_kernel::counter_identity::check_parent_compatibility(&prev_parents, &cand_parents) {
        ParentCompatibility::Preserved => {}
        ParentCompatibility::ParentChanged {
            object_type,
            previous_parent,
            candidate_parent,
        } => {
            return Err(refused(format!(
                "cannot change parent of object type `{object_type}` from `{}` to `{}`",
                parent_label(previous_parent),
                parent_label(candidate_parent),
            )));
        }
        ParentCompatibility::MissingParent {
            object_type,
            parent,
        } => {
            return Err(refused(format!(
                "cannot migrate object type `{object_type}` with missing parent `{parent}`"
            )));
        }
        ParentCompatibility::UnorderedDefinitions => {
            return Err(refused(
                "cannot verify object type parent compatibility for unordered definitions",
            ));
        }
    }
    for cand in candidate.object_types() {
        let name = cand.name.as_str();
        if !previous.has_type(name) {
            continue;
        }
        let prev_chain = previous.chain(name)?;
        let cand_chain = candidate.chain(name)?;
        if prev_chain != cand_chain {
            return Err(refused(format!(
                "cannot change storage chain of object type `{name}` from `{}` to `{}`",
                prev_chain.join(" -> "),
                cand_chain.join(" -> "),
            )));
        }
    }
    Ok(())
}

pub(crate) type StorageChains = BTreeMap<String, Option<Vec<String>>>;

pub(crate) fn storage_chains(
    object_types: &[ObjectTypeDef],
    wanted: impl Fn(&str) -> bool,
) -> StorageChains {
    let mut found = StorageChains::new();
    if !object_types.iter().any(|def| wanted(def.name.as_str())) {
        return found;
    }
    let catalog = norn_kernel::TypeCatalog::new(object_types);
    for def in object_types.iter().filter(|def| wanted(def.name.as_str())) {
        found
            .entry(def.name.as_str().to_owned())
            .or_insert_with(|| catalog.storage_chain(&def.name));
    }
    found
}

fn check_snapshot_historical_roots<E: SqlEngine>(
    engine: &E,
    chains: &StorageChains,
    added_roots: &BTreeMap<&str, &str>,
    worlds: &[String],
    used_roots: &mut BTreeMap<String, bool>,
) -> Result<(), CellError> {
    for (&name, &candidate_root) in added_roots {
        let Some(chain) = chains.get(name) else {
            continue;
        };
        let chain = chain.as_ref().ok_or_else(|| {
            refused(format!(
                "cannot verify historical storage root of object type `{name}`"
            ))
        })?;
        let old_root = crate::history_selection::storage_root(name, chain).ok_or_else(|| {
            refused(format!(
                "cannot verify historical storage root of object type `{name}`"
            ))
        })?;
        if old_root == candidate_root {
            continue;
        }
        let used = if let Some(&cached) = used_roots.get(old_root) {
            cached
        } else {
            let mut found = false;
            for world in worlds {
                if engine
                    .query_optional_ref(
                        &format!(
                            "SELECT 1 FROM \"{VERSIONS}\" WHERE \"world\" = ?1 AND \"root_type\" = ?2 LIMIT 1"
                        ),
                        params_ref![world.as_str(), old_root],
                        |row| row.get::<i64>(0),
                    )?
                    .is_some()
                {
                    found = true;
                    break;
                }
            }
            used_roots.insert(old_root.to_owned(), found);
            found
        };
        if used {
            return Err(refused(format!(
                "cannot reintroduce object type `{name}` under root `{candidate_root}` because retained versions exist under prior root `{old_root}`"
            )));
        }
    }
    Ok(())
}

fn load_installed_object_types<E: SqlEngine>(
    engine: &E,
    commit_seq: u64,
) -> Result<Vec<ObjectTypeDef>, CellError> {
    let record = crate::export_journal::read_record(engine, commit_seq)?.ok_or_else(|| {
        CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "installed definitions version has no export record".to_owned(),
        }
    })?;
    let install = record
        .definition_install
        .ok_or_else(|| CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "installed definitions version has no typed export record".to_owned(),
        })?;
    Ok(install.model.object_types)
}

fn installed_layouts<E: SqlEngine>(engine: &E) -> Result<Vec<(u64, u64, String)>, CellError> {
    let newest = crate::export_journal::head_hash(engine)?.map_or(0, |(commit_seq, _)| commit_seq);
    let newest = crate::read::to_i64(newest, "commit_seq")?;
    engine
        .query(
            &format!(
                r#"SELECT "version", "commit_seq", "ddl_hash" FROM "{DEFINITION_VERSION}" ORDER BY "version""#
            ),
            params![],
        )?
        .into_iter()
        .map(SqlRow)
        .map(|row| {
            let commit_seq =
                crate::history_selection::decode_high_water(Some(row.get(1)?), newest)
                    .ok_or(CellError::OutOfRange("definitions commit_seq"))?;
            let version = crate::read::to_u64(row.get(0)?, "definitions version")?;
            Ok((version, commit_seq, row.get(2)?))
        })
        .collect()
}

fn check_reintroduced_roots<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<(), CellError> {
    let mut added_roots = BTreeMap::new();
    for cand in candidate.object_types() {
        let name = cand.name.as_str();
        if previous.has_type(name) {
            continue;
        }
        let root = crate::history_selection::storage_root(name, candidate.chain(name)?)
            .ok_or_else(|| CellError::UnknownObjectType(name.to_owned()))?;
        added_roots.insert(name, root);
    }
    if added_roots.is_empty() {
        return Ok(());
    }
    let mut worlds = Vec::new();
    loop {
        let next = {
            let (sql, args) = match worlds.last().map(String::as_str) {
                None => (
                    format!("SELECT \"world\" FROM \"{VERSIONS}\" ORDER BY \"world\" ASC LIMIT 1"),
                    Vec::new(),
                ),
                Some(last) => (
                    format!(
                        "SELECT \"world\" FROM \"{VERSIONS}\" WHERE \"world\" > ?1 ORDER BY \"world\" ASC LIMIT 1"
                    ),
                    vec![SqlValueRef::Text(last)],
                ),
            };
            engine.query_optional_ref(&sql, &args, |row| row.get::<String>(0))?
        };
        let Some(world) = next else {
            break;
        };
        worlds.push(world);
    }
    if worlds.is_empty() {
        return Ok(());
    }
    let mut used_roots = BTreeMap::new();
    let mut seen_ddl_hashes = BTreeSet::new();
    seen_ddl_hashes.insert(previous.ddl_hash().to_owned());
    let mut saw_commit_one = false;
    let wanted = |name: &str| added_roots.contains_key(name);
    let _active = crate::store::last_version(engine, previous, earlier)?;
    for (version, commit_seq, ddl_hash) in installed_layouts(engine)? {
        if commit_seq == 1 {
            saw_commit_one = true;
        }
        if !seen_ddl_hashes.insert(ddl_hash) {
            continue;
        }
        let kept = earlier
            .borrow()
            .storage_chains((version, commit_seq), added_roots.keys().copied());
        let chains = if let Some(kept) = kept {
            kept
        } else {
            storage_chains(&load_installed_object_types(engine, commit_seq)?, wanted)
        };
        check_snapshot_historical_roots(engine, &chains, &added_roots, &worlds, &mut used_roots)?;
    }
    if !saw_commit_one {
        let (ddl_hash, initial) = crate::export_journal::initial_model(engine)?;
        if seen_ddl_hashes.insert(ddl_hash) {
            check_snapshot_historical_roots(
                engine,
                &storage_chains(&initial.object_types, wanted),
                &added_roots,
                &worlds,
                &mut used_roots,
            )?;
        }
    }
    Ok(())
}

fn check_storage_lineage_migration<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    earlier: &RefCell<EarlierMarkings>,
) -> Result<(), CellError> {
    check_surviving_lineage(previous, candidate)?;
    check_reintroduced_roots(engine, previous, candidate, earlier)
}

pub(crate) fn preflight_model_migration<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    (previous_artifacts, candidate_artifacts): (Option<&[ArtifactEnvelope]>, &[ArtifactEnvelope]),
    (retained, earlier): (
        Option<&crate::export::ExportRecord>,
        &RefCell<EarlierMarkings>,
    ),
    (cell_scope, known_identical_catalog): (&norn_ir::ScopeRef, Option<&Arc<EffectiveCatalog>>),
    law_check_at: Option<u64>,
) -> Result<MigrationPlan, CellError> {
    if retained.is_none() {
        check_storage_lineage_migration(engine, previous, candidate, earlier)?;
    }
    for t in &previous.schema().object_tables {
        match candidate.schema().object_table(t.object_type.as_str()) {
            None if table_has_rows(engine, &t.table)? => {
                return Err(refused(format!(
                    "cannot remove object type `{}` while rows exist",
                    t.object_type.as_str()
                )));
            }
            None => {}
            Some(next) => {
                let next_props: BTreeSet<&str> =
                    next.columns.iter().map(|c| c.property.as_str()).collect();
                for col in &t.columns {
                    if !next_props.contains(col.property.as_str())
                        && table_has_rows(engine, &t.table)?
                    {
                        return Err(refused(format!(
                            "cannot remove property `{}.{}` while rows exist",
                            t.object_type.as_str(),
                            col.property.as_str()
                        )));
                    }
                }
            }
        }
    }
    for t in &previous.schema().link_tables {
        if candidate
            .schema()
            .link_table(t.source.as_str(), t.link.as_str())
            .is_none()
            && table_has_rows(engine, &t.table)?
        {
            return Err(refused(format!(
                "cannot remove link `{}.{}` while edges exist",
                t.source.as_str(),
                t.link.as_str()
            )));
        }
    }
    let candidate_catalog = match known_identical_catalog {
        Some(cat) => Arc::clone(cat),
        None => Arc::new(crate::definition_scope::validated_effective_catalog(
            candidate_artifacts,
            "candidate",
            cell_scope,
        )?),
    };
    let repeated = retained.is_some();
    #[cfg(test)]
    let repeated = repeated || crate::test_door::earlier_install_checks();
    let pass = if repeated {
        ColumnPass::Repeated
    } else {
        ColumnPass::Preflight(previous)
    };
    for next in &candidate.schema().object_tables {
        if let Some(prev) = previous.schema().object_table(next.object_type.as_str()) {
            let props = candidate_catalog
                .object_type_named(next.object_type.as_str())
                .and_then(Result::ok)
                .map_or(&[][..], |t| t.properties.as_slice());
            check_or_apply_columns(engine, next, &prev.columns, props, pass)?;
        }
    }
    if retained.is_none() {
        check_link_fields(engine, previous, candidate)?;
        check_agg_rev_migration(engine, previous, candidate)?;
        crate::identity::preflight(engine, previous, candidate)?;
    }
    let law_checked = match law_check_at {
        Some(at) => v2_laws::validate_candidate_v2_laws(
            engine,
            previous,
            candidate,
            (previous_artifacts, candidate_artifacts),
            &candidate_catalog,
            (at, false),
        )?,
        None => 0,
    };
    Ok(MigrationPlan {
        candidate_catalog,
        law_checked,
    })
}

pub(crate) fn apply_model_migration<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    plan: &MigrationPlan,
    added: &dyn AddedDefaults,
) -> Result<(), CellError> {
    let run = |sql: String| engine.execute_batch(&sql);
    let drop_tbl = |name: &str| run(format!("DROP TABLE IF EXISTS {}", quote_identifier(name)));
    run(crate::identity::forget_other_rules(candidate)?)?;
    for t in &previous.schema().link_tables {
        if candidate
            .schema()
            .link_table(t.source.as_str(), t.link.as_str())
            .is_none()
        {
            drop_tbl(&t.table)?;
        }
    }
    for t in previous.schema().object_tables.iter().rev() {
        if candidate
            .schema()
            .object_table(t.object_type.as_str())
            .is_none()
        {
            drop_tbl(&t.table)?;
        }
    }
    for t in &candidate.schema().object_tables {
        if let Some(prev) = previous.schema().object_table(t.object_type.as_str()) {
            if !prev.has_overflow && t.has_overflow {
                engine.execute_batch(&format!(
                    "ALTER TABLE {} ADD COLUMN {} TEXT",
                    quote_identifier(&t.table),
                    quote_identifier(OVERFLOW_COLUMN)
                ))?;
            }
            let props = plan
                .candidate_catalog
                .object_type_named(t.object_type.as_str())
                .and_then(Result::ok)
                .map_or(&[][..], |o| o.properties.as_slice());
            let pass = ColumnPass::Apply(candidate, added);
            check_or_apply_columns(engine, t, &prev.columns, props, pass)?;
        } else if let Some(create) = t.statements.first() {
            engine.execute_batch(create)?;
        }
    }
    for t in &candidate.schema().link_tables {
        if previous
            .schema()
            .link_table(t.source.as_str(), t.link.as_str())
            .is_none()
            && let Some(create) = t.statements.first()
        {
            engine.execute_batch(create)?;
        }
    }
    for stmt in candidate
        .schema()
        .object_tables
        .iter()
        .flat_map(|t| t.statements.iter().skip(1))
        .chain(
            candidate
                .schema()
                .link_tables
                .iter()
                .flat_map(|t| t.statements.iter().skip(1)),
        )
    {
        engine.execute_batch(stmt)?;
    }
    Ok(())
}

pub(crate) fn query_invariant_object_page<E: SqlEngine>(
    engine: &E,
    table: &str,
    types: &[String],
    cursor: Option<&InvariantScanCursor>,
    limit: usize,
) -> Result<Vec<Vec<SqlValue>>, CellError> {
    let (types_json, lim, w, id) = (
        serde_json::to_string(types)?,
        i64::try_from(limit).unwrap_or(500),
        quote_identifier(WORLD_COLUMN),
        quote_identifier(ID_COLUMN),
    );
    let (filter, args) = match cursor {
        Some(c) => (
            format!(" AND ({w}>?3 OR ({w}=?3 AND {id}>?4))"),
            vec![
                SqlValue::from(types_json),
                SqlValue::from(lim),
                SqlValue::from(c.world.as_str()),
                SqlValue::from(c.id.as_str()),
            ],
        ),
        None => (
            String::new(),
            vec![SqlValue::from(types_json), SqlValue::from(lim)],
        ),
    };
    engine.query(
        &format!("SELECT {w},{id} FROM {} WHERE {} IN (SELECT value FROM json_each(?1)){filter} ORDER BY {w},{id} LIMIT ?2", quote_identifier(table), quote_identifier(TYPE_COLUMN)),
        &args,
    )
}

pub(crate) fn overlay_candidate_object_values(
    candidate: &Model,
    candidate_catalog: &EffectiveCatalog,
    object_type: &str,
    values: &mut BTreeMap<String, RuntimeValue>,
) -> Result<(), CellError> {
    if let Some(Ok(eff)) = candidate_catalog.object_type_named(object_type) {
        for prop in &eff.properties {
            let name = prop.id.as_str();
            if !values.contains_key(name)
                && prop.default().is_some()
                && candidate.column(object_type, name)?.column.column.is_some()
                && let Some(default) = migration_default(prop)?
            {
                values.insert(name.to_owned(), default);
            }
        }
    }
    Ok(())
}
