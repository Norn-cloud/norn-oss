use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::{GridIndex, GridIndexPage, GridKey, GridSeek};
use norn_cell::{HostReader, MAIN_WORLD, ObjectRecord};
use norn_ir::RuntimeValue;

use super::{
    Bound, Cursor, DevHost, DisclosedListed, DisclosedObjectQueryPage, NornAppliedQuery,
    NornQueryTotal, ObjectAccess, Refusal, RowVisibilityCache, ScanContext, grid_visibility_cached,
    held_marked_disclosed, listed_when, locked, not_found, note_marked_record, object_query,
    project_listed_row, project_object_query_page, quarantine_count_within, rows_with_sources,
    snapshot_moved,
};
use object_query::{Kind, ObjectQuery, Op, Operand, Scalar};

const POSITION_PREFIX: &str = "i:";

enum Plan {
    ById,
    Equality(GridIndex, GridKey),
    Sorted(GridIndex, String),
}

fn key(kind: &Kind, value: &Scalar) -> Option<GridKey> {
    match (kind, value) {
        (Kind::Text | Kind::Enum(_), Scalar::Text(text)) => Some(GridKey::Text(text.clone())),
        (Kind::Integer, Scalar::Number(number)) => number.to_i64().map(GridKey::Integer),
        (Kind::Boolean, Scalar::Bool(flag)) => Some(GridKey::Integer(i64::from(*flag))),
        _ => None,
    }
}

fn equality<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    object_type: &str,
    filter: &[object_query::Clause],
    sort: Option<&str>,
) -> Option<(GridIndex, GridKey)> {
    filter.iter().find_map(|clause| {
        if let (Op::Eq, Operand::One(value)) = (clause.op, &clause.operand)
            && sort.is_none_or(|property| property == clause.property)
        {
            let operand = key(&clause.kind, value)?;
            let index = reader.governed_grid_index(object_type, &clause.property, false)?;
            return Some((index, operand));
        }
        None
    })
}

fn compared_raw<E: SqlEngine, T>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
    indexed: Option<T>,
) -> Result<Option<T>, Refusal> {
    if indexed.is_none() {
        return Ok(None);
    }
    let catalog = host.marking_catalog(reader)?;
    if !catalog.is_empty() {
        note_marked_record();
    }
    let permitted = catalog.values().all(|marking| {
        matches!(
            marking.mask,
            norn_ir::MaskPolicy::Refuse {} | norn_ir::MaskPolicy::Null {}
        )
    });
    Ok(indexed.filter(|_| permitted))
}

pub(super) fn residual_filter_index<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
    object_type: &str,
    filter: &[object_query::Clause],
) -> Result<Option<(GridIndex, GridKey)>, Refusal> {
    compared_raw(host, reader, equality(reader, object_type, filter, None))
}

fn plan<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    object_type: &str,
    query: &ObjectQuery,
) -> Option<Plan> {
    let sort = match query.sort.as_slice() {
        [] => None,
        [sort] => Some(sort),
        _ => return None,
    };
    if let Some((index, operand)) = equality(
        reader,
        object_type,
        &query.filter,
        sort.map(|key| key.property.as_str()),
    ) {
        return Some(Plan::Equality(index, operand));
    }
    let sort = sort?;
    if !matches!(
        sort.kind,
        Kind::Text | Kind::Enum(_) | Kind::Integer | Kind::Boolean
    ) {
        return None;
    }
    reader
        .governed_grid_index(object_type, &sort.property, sort.descending)
        .map(|index| Plan::Sorted(index, sort.property.clone()))
}

enum Position {
    ById(Option<String>),
    Equality(Option<String>),
    Sorted(Option<(GridKey, String)>),
    Tail(Option<String>),
}

impl Position {
    fn read<E: SqlEngine>(
        &self,
        reader: &HostReader<'_, E>,
        object_type: &str,
        plan: &Plan,
        limit: usize,
    ) -> Result<Vec<ObjectRecord>, norn_cell::CellError> {
        let (index, equal, seek) = match (self, plan) {
            (Self::Equality(after), Plan::Equality(index, value)) => {
                (index, Some(value), GridSeek::Id(after.as_deref()))
            }
            (Self::Sorted(after), Plan::Sorted(index, _)) => {
                let after = after.as_ref().map(|(value, id)| (value, id.as_str()));
                (index, None, GridSeek::Value(after))
            }
            (Self::ById(after) | Self::Tail(after), _) => {
                return reader.governed_objects_after(
                    MAIN_WORLD,
                    object_type,
                    after.as_deref(),
                    limit,
                );
            }
            _ => return Err(norn_cell::CellError::OutOfRange("grid index position")),
        };
        reader.governed_grid_candidates(
            MAIN_WORLD,
            object_type,
            GridIndexPage {
                index,
                equal,
                seek,
                limit,
            },
        )
    }

    fn advance(&mut self, plan: &Plan, row: &ObjectRecord) -> Result<(), norn_cell::CellError> {
        match (self, plan) {
            (Self::ById(after) | Self::Equality(after) | Self::Tail(after), _) => {
                *after = Some(row.id.clone());
            }
            (Self::Sorted(after), Plan::Sorted(_, property)) => {
                let value = match row.values.get(property) {
                    Some(RuntimeValue::String(value)) => Some(GridKey::Text(value.clone())),
                    Some(RuntimeValue::Number(value)) => value.to_i64().map(GridKey::Integer),
                    Some(RuntimeValue::Bool(value)) => Some(GridKey::Integer(i64::from(*value))),
                    _ => None,
                }
                .ok_or(norn_cell::CellError::OutOfRange("grid index value"))?;
                *after = Some((value, row.id.clone()));
            }
            _ => return Err(norn_cell::CellError::OutOfRange("grid index position")),
        }
        Ok(())
    }

    fn includes(&self, query: &ObjectQuery, row: &DisclosedListed) -> bool {
        object_query::matches(&query.filter, row.comparable_values())
            && match self {
                Self::ById(_) | Self::Equality(_) => true,
                Self::Sorted(_) => position_key(query, row).is_some(),
                Self::Tail(_) => position_key(query, row).is_none(),
            }
    }
}

fn position_key(query: &ObjectQuery, row: &DisclosedListed) -> Option<GridKey> {
    let sort = query.sort.first()?;
    key(
        &sort.kind,
        &object_query::stored(row.comparable_values()?.get(&sort.property), &sort.kind)?,
    )
}

fn disclose<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    (candidates, query, plan): (Vec<super::RowWithSources>, &ObjectQuery, &Plan),
    mut wanted: impl FnMut(&DisclosedListed) -> bool,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    visibility_cache: &mut RowVisibilityCache<'_, E>,
) -> Result<Vec<DisclosedListed>, Refusal> {
    let visible = grid_visibility_cached(visibility_cache, candidates);
    let checked = held_marked_disclosed(host, access, actor, None, visible, start)?;
    let compared = query.compared();
    let mut out = Vec::new();
    for observed in checked.rows {
        out.extend(listed_when(
            !matches!(plan, Plan::ById),
            || {
                project_listed_row(host, actor, &checked.catalog, observed)
                    .inspect(|row| row.note_compared(&compared))
            },
            &mut wanted,
        ));
    }
    Ok(out)
}

fn resume<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    (actor, object_type): (&str, &str),
    (query, plan, id): (&ObjectQuery, &Plan, Option<&str>),
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    visibility_cache: &mut RowVisibilityCache<'_, E>,
) -> Result<Position, Refusal> {
    let Some(id) = id else {
        return Ok(match plan {
            Plan::ById => Position::ById(None),
            Plan::Equality(..) => Position::Equality(None),
            Plan::Sorted(..) => Position::Sorted(None),
        });
    };
    let candidates = locked(host, access, start, |reader| {
        rows_with_sources(
            reader,
            reader.governed_objects(MAIN_WORLD, object_type, &[id]),
        )
    })?;
    let row = disclose(
        host,
        access,
        actor,
        (candidates, query, plan),
        |row| object_query::matches(&query.filter, row.comparable_values()),
        start,
        visibility_cache,
    )?
    .into_iter()
    .next()
    .ok_or_else(object_query::cursor_invalid)?;
    Ok(match plan {
        Plan::ById => Position::ById(Some(id.to_owned())),
        Plan::Equality(..) => Position::Equality(Some(id.to_owned())),
        Plan::Sorted(..) => match position_key(query, &row) {
            Some(value) => Position::Sorted(Some((value, id.to_owned()))),
            None => Position::Tail(Some(id.to_owned())),
        },
    })
}

pub(super) fn page<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    context @ (_, object_type): (&str, &str),
    (query, bound, cursor): (&ObjectQuery, Bound, Option<&Cursor>),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<DisclosedObjectQueryPage>, Refusal> {
    let plan = locked(host, access, start, |reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
        }
        let indexed = compared_raw(host, reader, plan(reader, object_type, query))?;
        if indexed.is_some() {
            return Ok(indexed);
        }
        Ok(query.sort.is_empty().then_some(Plan::ById))
    })?;
    let Some(plan) = plan else {
        if cursor.is_some_and(|cursor| cursor.position.starts_with(POSITION_PREFIX)) {
            return Err(snapshot_moved());
        }
        return Ok(None);
    };
    let id = cursor
        .map(|cursor| {
            cursor
                .position
                .strip_prefix(POSITION_PREFIX)
                .ok_or_else(object_query::cursor_invalid)
        })
        .transpose()?;
    let mut position = resume(
        host,
        access,
        context,
        (query, &plan, id),
        start,
        visibility_cache,
    )?;
    let quarantine = quarantine_count_within(
        host,
        access,
        context,
        true,
        (&mut *start, &mut *visibility_cache),
    )?;
    let want = query.limit.saturating_add(1);
    let mut page = Vec::with_capacity(want);
    if !quarantine.all_held {
        fill_page(
            host,
            access,
            context,
            (query, &plan, &mut position),
            (want, &mut page),
            (start, visibility_cache),
        )?;
    }
    locked(host, access, start, |_| Ok(()))?;
    let (commit, revision) = start.unwrap_or_default();
    Ok(Some(finish_page(
        object_type,
        (query, bound, cursor),
        (commit, revision),
        page,
        quarantine.count,
    )))
}

fn fill_page<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    (actor, object_type): (&str, &str),
    (query, plan, position): (&ObjectQuery, &Plan, &mut Position),
    (want, page): (usize, &mut Vec<DisclosedListed>),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<(), Refusal> {
    let mut take = want;
    while page.len() < want {
        let candidates = locked(host, access, start, |reader| {
            rows_with_sources(reader, position.read(reader, object_type, plan, take))
        })?;
        let ended = candidates.len() < take;
        if let Some((last, _)) = candidates.last() {
            position.advance(plan, last).map_err(Refusal::host)?;
        }
        let before = page.len();
        let mut room = want.saturating_sub(before);
        page.extend(disclose(
            host,
            access,
            actor,
            (candidates, query, plan),
            |row| {
                let fits = room > 0 && position.includes(query, row);
                room = room.saturating_sub(usize::from(fits));
                fits
            },
            start,
            visibility_cache,
        )?);
        take = if page.len() == before {
            take.saturating_mul(2).min(super::SCAN_BATCH)
        } else {
            want.saturating_sub(page.len())
        };
        if ended {
            if matches!(position, Position::Sorted(_))
                && let Plan::Sorted(_, property) = plan
                && !query
                    .filter
                    .iter()
                    .any(|clause| clause.property == *property && clause.op != Op::Empty)
            {
                *position = Position::Tail(None);
                take = take.max(1);
            } else {
                break;
            }
        }
    }
    Ok(())
}

fn finish_page(
    object_type: &str,
    (query, bound, cursor): (&ObjectQuery, Bound, Option<&Cursor>),
    (commit, revision): (u64, Option<(u64, u64)>),
    mut page: Vec<DisclosedListed>,
    quarantine: u64,
) -> DisclosedObjectQueryPage {
    let more = page.len() > query.limit;
    let counted = page.len().saturating_add(usize::from(cursor.is_some()));
    let total = Some(NornQueryTotal {
        count: u64::try_from(counted).unwrap_or(u64::MAX),
        approximate: more || cursor.is_some(),
    });
    page.truncate(query.limit);
    let next = page.last().filter(|_| more).map(|row| {
        Cursor {
            bound,
            commit,
            revision,
            position: format!("{POSITION_PREFIX}{}", row.id()),
        }
        .encode()
    });
    project_object_query_page(
        object_type.to_owned(),
        page.iter().map(DisclosedListed::to_queried).collect(),
        quarantine,
        NornAppliedQuery {
            sort: query.sort_document(),
            filter: query.filter_document(),
        },
        next,
        total,
    )
}
