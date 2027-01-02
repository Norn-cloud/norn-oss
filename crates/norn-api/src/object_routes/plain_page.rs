use std::num::NonZeroUsize;

use norn_cell::MAIN_WORLD;
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::GridKey;
use norn_cell::plain_rows::{Order, PlainColumn, PlainRows};

use super::indexed_grid::{
    compared_raw, continued_row, disclose, finish_page, key, position_key, shown_total,
};
use super::{
    Bound, Cursor, DisclosedListed, DisclosedObjectQueryPage, KeptTotal, NornQueryTotal,
    ObjectAccess, QueryBounds, Reads, Refusal, SCAN_BATCH, ScanContext, TotalState,
    kept_total_within, locked, object_query, quarantine_count_within, reads_whole_types, row_order,
    rows_with_sources,
};
use object_query::{Kind, ObjectQuery, Op, Operand, SortKey};

const ROUNDS: usize = 4;

enum Plain<'q> {
    Equal(GridKey),
    Ordered(&'q SortKey, KeptTotal),
}

fn equal(query: &ObjectQuery) -> Option<(&str, GridKey)> {
    query.filter.iter().find_map(|clause| {
        let (Op::Eq, Operand::One(value)) = (clause.op, &clause.operand) else {
            return None;
        };
        Some((clause.property.as_str(), key(&clause.kind, value)?))
    })
}

fn readable<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (object_type, property): (&str, &str),
    most: usize,
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<PlainColumn>, Refusal> {
    let scope = host.scope().key();
    locked(host, access, start, |reader| {
        let model = reader.model();
        if !reads_whole_types(host, model, visibility_cache, object_type)
            || !model
                .object_types()
                .map(|definition| definition.name.as_str())
                .filter(|name| model.is_a(name, object_type))
                .all(|name| visibility_cache.whole_type(name, &scope) == (true, true))
            || model
                .marks_any_property(object_type, &[property].into())
                .map_err(Refusal::host)?
        {
            return Ok(None);
        }
        let Some(column) = compared_raw(host, reader, reader.plain_column(object_type, property))?
        else {
            return Ok(None);
        };
        Ok(reader
            .plain_rows_within(&column, most)
            .map_err(Refusal::host)?
            .then_some(column))
    })
}

fn plan<'q, E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    context @ (_, object_type): (&str, &str),
    (query, most): (&'q ObjectQuery, usize),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<(PlainColumn, Plain<'q>)>, Refusal> {
    let (property, asked) = match (query.sort.as_slice(), query.filter.as_slice()) {
        ([], [_, ..]) => {
            let Some((property, value)) = equal(query) else {
                return Ok(None);
            };
            (property, Some(value))
        }
        ([sort], []) => (sort.property.as_str(), None),
        _ => return Ok(None),
    };
    let Some(column) = readable(
        host,
        access,
        (object_type, property),
        most,
        (&mut *start, &mut *visibility_cache),
    )?
    else {
        return Ok(None);
    };
    if let Some(value) = asked {
        return Ok(Some((column, Plain::Equal(value))));
    }
    let total = kept_total_within(host, access, context, start, visibility_cache)?;
    let (TotalState::Counted(kept), Some(sort)) = (total, query.sort.first()) else {
        return Ok(None);
    };
    Ok(Some((column, Plain::Ordered(sort, kept))))
}

pub(super) fn page<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    context: (&str, &str),
    (query, bound, cursor, bounds): (&ObjectQuery, Bound, Option<&Cursor>, &QueryBounds),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<DisclosedObjectQueryPage>, Refusal> {
    let Some((column, plain)) = plan(
        host,
        access,
        context,
        (query, bounds.plain_rows),
        (&mut *start, &mut *visibility_cache),
    )?
    else {
        return Ok(None);
    };
    let after = cursor
        .map(|cursor| {
            continued_row(
                host,
                access,
                context,
                (query, &cursor.position, true),
                (&mut *start, &mut *visibility_cache),
            )
        })
        .transpose()?;
    let quarantine = quarantine_count_within(
        host,
        access,
        context,
        true,
        (&mut *start, &mut *visibility_cache),
    )?;
    let filled = if quarantine.all_held {
        Some(Vec::new())
    } else {
        let scan = (&mut *start, &mut *visibility_cache);
        match &plain {
            Plain::Equal(value) => Some(equal_rows(
                host,
                access,
                context,
                (query, &column, value, after, bounds.window),
                scan,
            )?),
            Plain::Ordered(sort, _) => {
                ordered_rows(host, access, context, (query, &column, sort, after), scan)?
            }
        }
    };
    let Some(page) = filled else {
        return Ok(None);
    };
    locked(host, access, start, |_| Ok(()))?;
    let total = match plain {
        Plain::Equal(_) => shown_total(query, cursor, page.len()),
        Plain::Ordered(_, kept) => NornQueryTotal {
            count: kept.listed,
            approximate: false,
        },
    };
    Ok(Some(finish_page(
        context.1,
        (query, bound),
        (start.unwrap_or_default(), total),
        page,
        quarantine.count,
    )))
}

fn equal_rows<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (actor, object_type): (&str, &str),
    (query, column, value, after, window): (
        &ObjectQuery,
        &PlainColumn,
        &GridKey,
        Option<DisclosedListed>,
        NonZeroUsize,
    ),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Vec<DisclosedListed>, Refusal> {
    let scope = host.scope().key();
    let want = NonZeroUsize::MIN.saturating_add(query.limit);
    let mut after = after.map(|row| row.id().to_owned());
    let mut take = want;
    let mut page = Vec::with_capacity(want.get());
    while page.len() < want.get() {
        let (candidates, next) = locked(host, access, start, |reader| {
            let found = reader
                .plain_equal(
                    MAIN_WORLD,
                    &PlainRows {
                        object_type,
                        scope: &scope,
                        column,
                    },
                    (value, after.as_deref()),
                    (window, take),
                )
                .map_err(Refusal::host)?;
            Ok((rows_with_sources(reader, Ok(found.records))?, found.next))
        })?;
        let mut room = want.get().saturating_sub(page.len());
        page.extend(disclose(
            host,
            access,
            actor,
            (candidates, query, true),
            |row| {
                let fits =
                    room > 0 && object_query::matches(&query.filter, row.comparable_values());
                room = room.saturating_sub(usize::from(fits));
                fits
            },
            start,
            visibility_cache,
        )?);
        take = take.saturating_mul(NonZeroUsize::MIN.saturating_add(1));
        take = take.min(NonZeroUsize::MIN.saturating_add(SCAN_BATCH));
        let Some(next) = next else {
            break;
        };
        after = Some(next);
    }
    Ok(page)
}

fn ordered_rows<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (actor, object_type): (&str, &str),
    (query, column, sort, after): (
        &ObjectQuery,
        &PlainColumn,
        &SortKey,
        Option<DisclosedListed>,
    ),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<Vec<DisclosedListed>>, Refusal> {
    let scope = host.scope().key();
    let want = query.limit.saturating_add(1);
    let order = Order {
        descending: sort.descending,
        declared: match &sort.kind {
            Kind::Enum(values) => Some(values.as_slice()),
            _ => None,
        },
    };
    let mut after = after.map(|row| (position_key(query, &row), row.id().to_owned()));
    let mut take = want;
    let mut page: Vec<DisclosedListed> = Vec::with_capacity(want);
    for _ in 0..ROUNDS {
        let (candidates, present) = locked(host, access, start, |reader| {
            let seek = after
                .as_ref()
                .map(|(value, id)| (value.as_ref(), id.as_str()));
            let found = reader
                .plain_ordered(
                    MAIN_WORLD,
                    &PlainRows {
                        object_type,
                        scope: &scope,
                        column,
                    },
                    (order, seek),
                    take,
                )
                .map_err(Refusal::host)?;
            let rows = rows_with_sources(reader, Ok(found.records))?;
            Ok((rows, found.present))
        })?;
        let ended = candidates.len() < take;
        let places = candidates
            .iter()
            .enumerate()
            .map(|(at, (row, _))| (row.id.clone(), at < present))
            .collect::<std::collections::BTreeMap<_, _>>();
        let last = candidates.last().map(|(row, _)| {
            let value = object_query::stored(row.values.get(&sort.property), &sort.kind);
            let value = value.filter(|_| present == candidates.len());
            (
                value.and_then(|value| key(&sort.kind, &value)),
                row.id.clone(),
            )
        });
        let shown = disclose(
            host,
            access,
            actor,
            (candidates, query, true),
            |_| true,
            start,
            visibility_cache,
        )?;
        let as_placed = shown
            .iter()
            .all(|row| places.get(row.id()) == Some(&position_key(query, row).is_some()))
            && shown.windows(2).all(
                |pair| matches!(pair, [one, two] if row_order(query, one) < row_order(query, two)),
            );
        if !as_placed {
            return Ok(None);
        }
        page.extend(shown);
        page.truncate(want);
        if ended || page.len() == want {
            return Ok(Some(page));
        }
        after = last;
        take = take.saturating_mul(2).min(SCAN_BATCH);
    }
    Ok(None)
}
