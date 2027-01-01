use std::collections::BTreeSet;
use std::sync::Arc;

use http::StatusCode;
use norn_cell::TallyPlan;
use norn_cell::disclosure::PermittedTally;
use norn_cell::engine::SqlEngine;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::RuntimeValue;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewValue};
use norn_olap_datafusion::snapshot_bus::{ArrowSnapshotBus, SnapshotTable};
use norn_olap_datafusion::v2_view::{KEPT_ROW, KeptTotal, query_kept_view};

use super::{
    Read, Reading, ViewObjectDescriptor, open_columns, pages, referenced_properties, scan_program,
    view_refusal,
};
use crate::object_routes::{
    MAX_QUERY_SCAN, RowVisibilityCache, locked_store, not_found, reads_whole_types,
};
use crate::privacy::cell_disclosure::permitted_tally;
use crate::refusal::Refusal;

type Snapshot =
    fn(&ViewIrV2, &str, Arc<LabelCatalog>, u64, SnapshotTable) -> Result<ArrowSnapshotBus, Refusal>;

fn summed_scale(object: &ViewObjectDescriptor, property: &str) -> Option<Option<u8>> {
    let mut ty = object.properties.get(property)?.ty.as_ref()?;
    if let CoreType::Option { inner } = ty {
        ty = inner.as_ref();
    }
    match ty {
        CoreType::Int(_) => Some(None),
        CoreType::Decimal(decimal) => Some(Some(decimal.scale)),
        CoreType::Quantity(quantity) => Some(Some(quantity.amount.scale)),
        CoreType::Bool
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Currency
        | CoreType::Date
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

pub(super) fn tally_plan(view: &ViewIrV2, object: &ViewObjectDescriptor) -> Option<TallyPlan> {
    if !norn_olap_datafusion::v2_view::grouped(view)
        || !view.joins.is_empty()
        || view.paths().iter().any(|(_, path)| !path.hops.is_empty())
    {
        return None;
    }
    let grouped: BTreeSet<String> = view
        .group_by
        .iter()
        .map(|property| property.as_str().to_owned())
        .collect();
    let mut keys = grouped.clone();
    let mut sums = std::collections::BTreeMap::new();
    if let Some(filter) = &view.filter {
        scan_program(&filter.program, &mut keys, &mut BTreeSet::new());
    }
    for column in &view.select {
        match &column.value {
            ViewValue::Field { path } => {
                if !grouped.contains(path.property.as_str()) {
                    return None;
                }
            }
            ViewValue::Computed { rule } => {
                let mut read = BTreeSet::new();
                scan_program(&rule.program, &mut read, &mut BTreeSet::new());
                if !read.is_subset(&grouped) {
                    return None;
                }
            }
            ViewValue::Aggregate { fun, path } => match (fun, path) {
                (AggFn::Count, None) => {}
                (AggFn::Count, Some(_)) => return None,
                (AggFn::Sum | AggFn::Avg, Some(path)) => {
                    let name = path.property.as_str();
                    sums.insert(name.to_owned(), summed_scale(object, name)?);
                }
                (AggFn::Min | AggFn::Max, Some(path)) => {
                    keys.insert(path.property.as_str().to_owned());
                }
                (AggFn::Sum | AggFn::Avg | AggFn::Min | AggFn::Max, None) => return None,
            },
        }
    }
    Some(TallyPlan {
        object_type: view.from.0.as_str().to_owned(),
        keys,
        sums,
        marked: referenced_properties(view),
    })
}

fn permitted<E: SqlEngine>(
    reading: &Reading<'_, '_, E>,
    plan: &TallyPlan,
) -> Result<Option<(PermittedTally, u64)>, Refusal> {
    let &Reading {
        host,
        access,
        actor,
        selected,
        ..
    } = reading;
    let mut start = None;
    let mut visibility = RowVisibilityCache::new(host, access, actor);
    let tally = locked_store(host, access, &mut start, |store, reader| {
        if !reader.model().has_type(&plan.object_type) {
            return Err(not_found());
        }
        if !reads_whole_types(host, reader.model(), &visibility, &plan.object_type) {
            return Ok(None);
        }
        let catalog = host.marking_catalog(reader)?;
        permitted_tally(
            host,
            store,
            actor,
            (&catalog, selected.map(|policy| &policy.reveal)),
            plan,
            |name, scope| visibility.whole_type(name, scope),
        )
    })?;
    Ok(tally.zip(start.map(|(version, _)| version)))
}

pub(super) fn report_unanswered<E: SqlEngine>(
    reading: &Reading<'_, '_, E>,
    refusal: &Refusal,
) -> Result<(), Refusal> {
    if refusal.status == StatusCode::INTERNAL_SERVER_ERROR.as_u16() {
        let view = &reading.view.view_id;
        let cause = refusal
            .extra
            .as_ref()
            .and_then(|extra| extra.cause.as_ref());
        return reading.host.with_store(|store| {
            let _reported = store.enforce_invariant_failed_fmt(
                "CELL-KEPT-TALLY-2",
                format_args!(
                    "{view} was read from its records: {}",
                    cause.unwrap_or(&refusal.code)
                ),
            );
            Ok(())
        });
    }
    Ok(())
}

pub(super) fn read_kept<E: SqlEngine>(
    reading: &Reading<'_, '_, E>,
    labels: &pages::Labels,
    snapshot: Snapshot,
) -> Result<Option<Read>, Refusal> {
    let view = reading.view;
    let index = reading.definitions.2;
    let Some(plan) = index
        .tally(&view.view_id)
        .filter(|_| reading.lookup.is_none())
    else {
        return Ok(None);
    };
    let Some((tally, version)) = permitted(reading, plan)? else {
        return Ok(None);
    };
    if tally.rows().is_empty() {
        return Ok(None);
    }
    let examined =
        usize::try_from(tally.examined()).map_err(|_error| pages::aggregate_bound_exceeded())?;
    let mut budget = pages::Budget::within(reading.host.scanned_records);
    budget.charge_records(examined)?;
    for (row, (values, _)) in tally.rows().iter().enumerate() {
        let records = tally
            .total(None, &BTreeSet::from([row]))
            .ok_or_else(|| Refusal::host("a missing kept total"))?
            .records;
        budget.charge_kept(values, plan.sums.keys(), records)?;
    }
    let rows = tally
        .rows()
        .iter()
        .enumerate()
        .map(|(row, (values, markings))| {
            let row = i64::try_from(row).map_err(|_error| pages::aggregate_bound_exceeded())?;
            let mut values = values.clone();
            values.insert(KEPT_ROW.to_owned(), RuntimeValue::from(row));
            Ok((values, Some(markings.clone())))
        })
        .collect::<Result<Vec<pages::SourceRow>, Refusal>>()?;
    let mut labels = labels.clone();
    labels.absorb(&rows);
    let closed = labels.closed(view)?;
    if reading.refuses(&closed) {
        return Ok(None);
    }
    let open = open_columns(view, &closed);
    let table = labels
        .clone()
        .with_kept_rows()
        .table(&open, &rows, &mut pages::Budget::new())?;
    let catalog = Arc::new(LabelCatalog::new(index.markings()));
    let page = snapshot(&open, &reading.host.scope().key(), catalog, version, table)?;
    let (clearance, declassify) = labels.grants();
    let answered = query_kept_view(
        (&open, &page),
        (clearance, declassify),
        (reading.limit, MAX_QUERY_SCAN),
        |property, rows| {
            let totals = tally.total(property, rows)?;
            Some(KeptTotal {
                records: totals.records,
                present: totals.present,
                sum: totals.sum,
                scale: property.and_then(|name| plan.sums.get(name).copied().flatten()),
            })
        },
    )
    .and_then(|answered| answered.json_rows())
    .map_err(|error| view_refusal(&view.view_id, error))?;
    if let Some(read) = reading.opening {
        read.set(read.get().saturating_add(examined));
    }
    reading
        .answer(labels, closed, answered, version, None)
        .map(Some)
}
