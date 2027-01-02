use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use norn_cell::MAIN_WORLD;
use norn_cell::engine::SqlEngine;
use norn_cell::flow_run::GridKey;
use norn_cell::plain_rows::{Order, PlainColumn};

use super::indexed_grid::{continued_row, disclose, finish_page, key, position_key, shown_total};
use super::{
    BestPage, Bound, Cursor, DisclosedListed, DisclosedObjectQueryPage, KeptTotal, MAX_SORTED_ROWS,
    NornQueryTotal, ObjectAccess, QueryBounds, Reads, Refusal, SCAN_BATCH, ScanContext, TotalState,
    kept_total_within, locked, not_found, object_query, reads_whole_types, row_order,
    rows_with_sources,
};
use object_query::{Kind, ObjectQuery, Op, Operand, SortKey};

type Marked = Option<BTreeSet<String>>;
type Source<'a> = (&'a PlainColumn, Option<&'a BTreeSet<String>>);

enum Plain<'q> {
    Equal(GridKey, Marked),
    Ordered(&'q SortKey, BTreeSet<String>, KeptTotal),
}

fn readable<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (object_type, property): (&str, &str),
    (bounded, set_aside): (bool, usize),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<(PlainColumn, Marked)>, Refusal> {
    let scope = host.scope().key();
    locked(host, access, start, |reader| {
        let model = reader.model();
        if !model.has_type(object_type) {
            return Err(not_found());
        }
        if !reads_whole_types(host, model, visibility_cache, object_type)
            || !model
                .object_types()
                .map(|definition| definition.name.as_str())
                .filter(|name| model.is_a(name, object_type))
                .all(|name| visibility_cache.whole_type(name, &scope) == (true, true))
        {
            return Ok(None);
        }
        let Some(column) = reader
            .plain_column(object_type, property, &scope)
            .map_err(Refusal::host)?
        else {
            return Ok(None);
        };
        if bounded
            && !reader
                .plain_rows_within(&column, MAX_SORTED_ROWS)
                .map_err(Refusal::host)?
        {
            return Ok(None);
        }
        let marked = reader
            .marked_ids(MAIN_WORLD, &column, set_aside)
            .map_err(Refusal::host)?;
        Ok(Some((column, marked)))
    })
}

fn plan<'q, E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    context @ (_, object_type): (&str, &str),
    (query, bounds): (&'q ObjectQuery, &QueryBounds),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<(PlainColumn, Plain<'q>)>, Refusal> {
    let sort = match query.sort.as_slice() {
        [] => None,
        [sort] if query.filter.is_empty() => Some(sort),
        _ => return Ok(None),
    };
    let Some(sort) = sort else {
        for clause in &query.filter {
            if let (Op::Eq, Operand::One(value)) = (clause.op, &clause.operand)
                && let Some(value) = key(&clause.kind, value)
                && let Some((column, marked)) = readable(
                    host,
                    access,
                    (object_type, &clause.property),
                    (false, bounds.set_aside),
                    (&mut *start, &mut *visibility_cache),
                )?
            {
                return Ok(Some((column, Plain::Equal(value, marked))));
            }
        }
        return Ok(None);
    };
    let Some((column, Some(marked))) = readable(
        host,
        access,
        (object_type, &sort.property),
        (true, bounds.set_aside),
        (&mut *start, &mut *visibility_cache),
    )?
    else {
        return Ok(None);
    };
    Ok(
        match kept_total_within(host, access, context, start, visibility_cache)? {
            TotalState::Counted(kept) => Some((column, Plain::Ordered(sort, marked, kept))),
            TotalState::Counting | TotalState::NotKept => None,
        },
    )
}

pub(super) fn page<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    context: (&str, &str),
    (query, bound, cursor, bounds): (&ObjectQuery, Bound, Option<&Cursor>, &QueryBounds),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<DisclosedObjectQueryPage>, Refusal> {
    if !bounds.plain {
        return Ok(None);
    }
    let Some((column, plain)) = plan(
        host,
        access,
        context,
        (query, bounds),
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
    let scan = (&mut *start, &mut *visibility_cache);
    let (page, total) = match plain {
        Plain::Equal(value, marked) => {
            let page = equal_rows(
                host,
                access,
                context,
                (
                    query,
                    (&column, marked.as_ref()),
                    &value,
                    after,
                    bounds.window,
                ),
                scan,
            )?;
            let total = shown_total(query, cursor, page.len());
            (page, total)
        }
        Plain::Ordered(sort, marked, kept) => {
            let found = ordered_rows(
                host,
                access,
                context,
                (query, (&column, &marked), sort, after),
                scan,
            )?;
            let Some(page) = found else {
                return Ok(None);
            };
            let total = NornQueryTotal {
                count: kept.listed,
                approximate: false,
            };
            (page, total)
        }
    };
    locked(host, access, start, |_| Ok(()))?;
    Ok(Some(finish_page(
        context.1,
        (query, bound),
        (start.unwrap_or_default(), total),
        page,
        0,
    )))
}

fn equal_rows<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (actor, _): (&str, &str),
    (query, source, value, after, window): (
        &ObjectQuery,
        Source<'_>,
        &GridKey,
        Option<DisclosedListed>,
        NonZeroUsize,
    ),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Vec<DisclosedListed>, Refusal> {
    let want = query.limit.saturating_add(1);
    let most = NonZeroUsize::MIN.saturating_add(SCAN_BATCH);
    let mut after = after.map(|row| row.id().to_owned());
    let mut take = NonZeroUsize::MIN.saturating_add(query.limit);
    let mut page = Vec::with_capacity(want);
    while page.len() < want {
        let (candidates, next) = locked(host, access, start, |reader| {
            let found = reader
                .plain_equal(
                    MAIN_WORLD,
                    source,
                    (value, after.as_deref()),
                    (window, take),
                )
                .map_err(Refusal::host)?;
            Ok((rows_with_sources(reader, Ok(found.records))?, found.next))
        })?;
        let room = want.saturating_sub(page.len());
        page.extend(disclose(
            host,
            access,
            actor,
            (candidates, query, false),
            (room, |row: &DisclosedListed| {
                object_query::matches(&query.filter, row.comparable_values())
            }),
            start,
            visibility_cache,
        )?);
        take = take.saturating_add(take.get()).min(most);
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
    (query, source @ (_, marked), sort, after): (
        &ObjectQuery,
        (&PlainColumn, &BTreeSet<String>),
        &SortKey,
        Option<DisclosedListed>,
    ),
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Option<Vec<DisclosedListed>>, Refusal> {
    let want = query.limit.saturating_add(1);
    let order = Order {
        descending: sort.descending,
        declared: match &sort.kind {
            Kind::Enum(values) => Some(values.as_slice()),
            _ => None,
        },
    };
    let found = locked(host, access, start, |reader| {
        let ids = marked.iter().map(String::as_str).collect::<Vec<_>>();
        let aside = reader.governed_objects(MAIN_WORLD, object_type, &ids);
        let value = after.as_ref().and_then(|row| position_key(query, row));
        let seek = after.as_ref().map(|row| (value.as_ref(), row.id()));
        let Some(found) = reader
            .plain_ordered(MAIN_WORLD, source, (order, seek), want)
            .map_err(Refusal::host)?
        else {
            return Ok(None);
        };
        Ok(Some((
            rows_with_sources(reader, aside)?,
            rows_with_sources(reader, Ok(found.records))?,
            found.present,
        )))
    })?;
    let Some((aside, candidates, present)) = found else {
        return Ok(None);
    };
    let placed = candidates
        .iter()
        .enumerate()
        .map(|(at, (row, _))| (row.id.clone(), at < present))
        .collect::<Vec<_>>();
    let after = after.map(|row| row_order(query, &row));
    let mut best = BestPage::new(after, want);
    for row in disclose(
        host,
        access,
        actor,
        (aside, query, false),
        (usize::MAX, |_: &DisclosedListed| true),
        &mut *start,
        &mut *visibility_cache,
    )? {
        best.offer(row_order(query, &row), row);
    }
    let shown = disclose(
        host,
        access,
        actor,
        (candidates, query, true),
        (usize::MAX, |_: &DisclosedListed| true),
        start,
        visibility_cache,
    )?;
    let as_placed = shown
        .iter()
        .map(|row| (row.id().to_owned(), position_key(query, row).is_some()));
    if !as_placed.eq(placed) {
        return Ok(None);
    }
    for row in shown {
        best.offer(row_order(query, &row), row);
    }
    Ok(Some(best.into_rows()))
}
