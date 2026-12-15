//! Binding-indexed / sorted pagination types and key-order object listing.

use std::collections::BTreeSet;

use norn_projections::sqlite_ddl::{ID_COLUMN, TYPE_COLUMN, WORLD_COLUMN, quote_identifier};
use serde::{Deserialize, Serialize};

use super::{HostReader, ObjectRecord, placeholders, to_i64, to_u64};
use crate::engine::{MAX_PARAMETERS, MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;

/// One bounded root candidate for a `WidgetIR` key-order scan.
#[derive(Debug)]
pub struct BindingRootCandidate {
    /// Owned identity when it fits the fresh request's candidate budget.
    /// An intrinsically oversized identity is unavailable and omitted.
    pub identity: Option<(String, String)>,
    /// Persistent high-water locator; zero means the scan reached its end.
    pub locator: u64,
    /// Whether another raw candidate follows this position.
    pub has_more: bool,
}

/// A sort value retained in a sealed widget-list continuation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BindingSortValue {
    /// An integer or boolean column value.
    Integer(i64),
    /// A text, enum, or date column value.
    Text(String),
    /// A nullable sort property with no value.
    Null,
}

/// A stable keyset boundary for a sorted widget list.
///
/// The sort value and identity are copied into the sealed cursor so a deleted
/// boundary row cannot invalidate the next page's seek.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BindingSortedPosition {
    /// The property's SQLite sort value.
    pub value: BindingSortValue,
    /// The identity tie-breaker, always ascending.
    pub identity: String,
}

/// Encode a sealed sort cursor value for SQLite, returning `true` when an
/// integer outside `±MAX_SAFE_INTEGER` travels as decimal text and needs
/// `CAST(? AS INTEGER)` for numeric index comparison.
pub(crate) fn binding_sort_sql_value(value: &BindingSortValue) -> (SqlValue, bool) {
    match value {
        BindingSortValue::Integer(value)
            if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(value) =>
        {
            (SqlValue::Integer(*value), false)
        }
        BindingSortValue::Integer(value) => (SqlValue::Text(value.to_string()), true),
        BindingSortValue::Text(value) => (SqlValue::from(value.clone()), false),
        BindingSortValue::Null => (SqlValue::Null, false),
    }
}

/// Decode a fetched sort column value (projected as text for `INTEGER` columns
/// so full 64-bit signed integers cross the host seam without loss).
pub(crate) fn decode_binding_sort_value(
    value: &SqlValue,
    is_integer: bool,
) -> Option<BindingSortValue> {
    match value {
        SqlValue::Null => Some(BindingSortValue::Null),
        SqlValue::Integer(value) => Some(BindingSortValue::Integer(*value)),
        SqlValue::Text(value) if is_integer => {
            value.parse::<i64>().ok().map(BindingSortValue::Integer)
        }
        SqlValue::Text(value) => Some(BindingSortValue::Text(value.clone())),
        SqlValue::Real(_) | SqlValue::Blob(_) => None,
    }
}

/// One bounded candidate from an indexed widget sort scan.
#[derive(Debug)]
pub struct BindingSortedCandidate {
    /// Owned identity when both identity and sort position fit the request.
    pub identity: Option<(String, String)>,
    /// Stable position to seal as the continuation boundary.
    pub position: Option<BindingSortedPosition>,
    /// Whether another raw candidate follows this position.
    pub has_more: bool,
}

impl<E: SqlEngine> HostReader<'_, E> {
    /// Up to `limit` objects of `object_type` (or of a subtype) in `world`,
    /// ordered by id.
    ///
    /// # Errors
    ///
    /// Unknown type; SQL engine or decode errors.
    pub fn list(
        &self,
        world: &str,
        object_type: &str,
        limit: usize,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        self.list_after(world, object_type, None, limit)
    }

    /// Up to `limit` objects after `after` of `object_type` (and its
    /// subtypes) in `world`, ordered by the root identity key. The root
    /// table's `(world, id)` primary key makes each identity unique across
    /// the hierarchy, so the key is also a stable tie-break for concrete
    /// object types.
    ///
    /// # Errors
    ///
    /// Unknown type; SQL engine or decode errors.
    pub fn list_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        let ids = self.type_ids_after(world, object_type, after, limit)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(record) = self.object(world, object_type, &id)? {
                out.push(record);
            }
        }
        Ok(out)
    }

    /// The first `limit` identity keys after `after` of `object_type` (and
    /// its subtypes) in `world`, in key order. Reads no object values.
    pub(crate) fn type_ids_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<BTreeSet<String>, CellError> {
        self.check_live()?;
        let tables = self.model.tables(object_type)?;
        let Some(root) = tables.first() else {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        };
        if limit == 0 {
            return Ok(BTreeSet::new());
        }
        let safe_max = usize::try_from(MAX_SAFE_INTEGER).unwrap_or(usize::MAX);
        let cap = limit.min(safe_max);
        let fetch = i64::try_from(cap)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER);
        let type_names: Vec<String> = self
            .model
            .object_types()
            .filter(|definition| self.model.is_a(definition.name.as_str(), object_type))
            .map(|definition| definition.name.as_str().to_owned())
            .collect();
        let after_clause = if after.is_some() {
            format!(" AND {} > ?", quote_identifier(ID_COLUMN))
        } else {
            String::new()
        };
        let fixed_parameters = if after.is_some() { 3 } else { 2 };
        let chunk_size = MAX_PARAMETERS.saturating_sub(fixed_parameters).max(1);
        let mut ids = BTreeSet::new();
        for type_chunk in type_names.chunks(chunk_size) {
            let placeholders = placeholders(type_chunk.len());
            let sql = format!(
                "SELECT {} FROM {} WHERE {} = ? AND {} IN ({placeholders}){after_clause} ORDER BY {} LIMIT ?",
                quote_identifier(ID_COLUMN),
                quote_identifier(&root.table),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(TYPE_COLUMN),
                quote_identifier(ID_COLUMN),
            );
            let mut bindings =
                Vec::with_capacity(type_chunk.len().saturating_add(fixed_parameters));
            bindings.push(SqlValue::from(world));
            bindings.extend(type_chunk.iter().map(|name| SqlValue::from(name.as_str())));
            if let Some(after) = after {
                bindings.push(SqlValue::from(after));
            }
            bindings.push(SqlValue::from(fetch));
            for values in self.conn.query(&sql, &bindings)? {
                let id: String = SqlRow(values).get(0)?;
                ids.insert(id);
                if ids.len() > cap {
                    let _ignored = ids.pop_last();
                }
            }
        }
        Ok(ids)
    }

    /// The ids and concrete types of at most `max_rows` rows of the root
    /// table of `object_type`'s hierarchy in `world`, by id, and whether
    /// that was every row. Every examined row counts, whatever its type, so
    /// the work is bounded however many siblings share the table.
    ///
    /// # Errors
    ///
    /// Unknown type; SQL engine errors.
    pub fn root_rows(
        &self,
        world: &str,
        object_type: &str,
        max_rows: usize,
    ) -> Result<(Vec<(String, String)>, bool), CellError> {
        self.check_live()?;
        let root = self.root_type(object_type)?;
        let table = self.model.table(root)?;
        let sql = format!(
            "SELECT {}, {} FROM {} WHERE {} = ?1 ORDER BY {} LIMIT ?2",
            quote_identifier(ID_COLUMN),
            quote_identifier(TYPE_COLUMN),
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        let safe_max_rows = usize::try_from(MAX_SAFE_INTEGER)
            .unwrap_or(usize::MAX)
            .saturating_sub(1);
        let max_rows = max_rows.min(safe_max_rows);
        let fetch = i64::try_from(max_rows.saturating_add(1)).unwrap_or(MAX_SAFE_INTEGER);
        let rows = self.conn.query(&sql, params![world, fetch])?;
        let mut out = Vec::new();
        let mut exhausted = true;
        for values in rows {
            let row = SqlRow(values);
            if out.len() >= max_rows {
                exhausted = false;
                break;
            }
            out.push((row.get(0)?, row.get(1)?));
        }
        Ok((out, exhausted))
    }
}

fn order_link_candidate_heads<E: SqlEngine>(
    engine: &E,
    locators: &[u64],
) -> Result<Vec<u64>, CellError> {
    if locators.is_empty() {
        return Ok(Vec::new());
    }
    let mut bindings = Vec::with_capacity(locators.len());
    let mut placeholders = Vec::with_capacity(locators.len());
    for locator in locators {
        let index = bindings
            .len()
            .checked_add(1)
            .ok_or(CellError::OutOfRange("link candidate parameter index"))?;
        placeholders.push(format!("?{index}"));
        bindings.push(SqlValue::from(to_i64(*locator, "link scan locator")?));
    }
    engine
        .query(
            &format!(
                "SELECT rowid FROM \"{}\" WHERE rowid IN ({}) ORDER BY \"link_table\" COLLATE BINARY, \"source\" COLLATE BINARY, \"target\" COLLATE BINARY",
                crate::system::LINK_VERSIONS,
                placeholders.join(", ")
            ),
            &bindings,
        )?
        .into_iter()
        .map(|values| to_u64(SqlRow(values).get(0)?, "link scan locator"))
        .collect()
}

fn inline_candidate_key(row: &[SqlValue]) -> Option<(&[u8], &[u8], &[u8])> {
    match (row.get(7), row.get(8), row.get(9)) {
        (Some(SqlValue::Text(t)), Some(SqlValue::Text(s)), Some(SqlValue::Text(k))) => {
            Some((t.as_bytes(), s.as_bytes(), k.as_bytes()))
        }
        _other => None,
    }
}

pub(super) fn merge_link_candidate_metadata<E: SqlEngine>(
    engine: &E,
    streams: &[Vec<Vec<SqlValue>>],
    limit: usize,
) -> Result<Vec<Vec<SqlValue>>, CellError> {
    let target = limit.saturating_add(1);
    if let [only] = streams {
        return Ok(only.iter().take(target).cloned().collect());
    }
    let mut merged = Vec::with_capacity(target);
    let mut stream_indices = vec![0_usize; streams.len()];
    while merged.len() < target {
        let mut head_locators = Vec::with_capacity(streams.len());
        let mut best_inline = None;
        let mut all_inline = true;
        for (stream, index) in streams.iter().zip(&stream_indices) {
            let Some(row) = stream.get(*index) else {
                continue;
            };
            let locator = to_u64(SqlRow(row.clone()).get(0)?, "link scan locator")?;
            head_locators.push(locator);
            if all_inline {
                if let Some(key) = inline_candidate_key(row) {
                    if best_inline.is_none_or(|(best, _)| key < best) {
                        best_inline = Some((key, locator));
                    }
                } else {
                    all_inline = false;
                }
            }
        }
        let selected_locator = if let [only] = head_locators.as_slice() {
            *only
        } else if head_locators.is_empty() {
            break;
        } else if all_inline && let Some((_, locator)) = best_inline {
            locator
        } else if let Some(locator) = order_link_candidate_heads(engine, &head_locators)?
            .first()
            .copied()
        {
            locator
        } else {
            break;
        };
        let mut selected = None;
        for (stream, index) in streams.iter().zip(&mut stream_indices) {
            if let Some(row) = stream.get(*index)
                && to_u64(SqlRow(row.clone()).get(0)?, "link scan locator")? == selected_locator
            {
                if selected.is_none() {
                    selected = Some(row.clone());
                }
                *index = (*index).saturating_add(1);
            }
        }
        merged.push(selected.ok_or_else(|| {
            CellError::Engine("link candidate merge lost its selected row".to_owned())
        })?);
    }
    Ok(merged)
}
