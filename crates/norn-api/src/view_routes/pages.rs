use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{MAIN_WORLD, engine::SqlEngine};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::{label::LabelSet, ty::CoreType, view::ViewIrV2};
use norn_olap_datafusion::snapshot_bus::{
    ArrowSnapshotBus, SnapshotTable, label_flows_to, label_join,
};
use norn_olap_datafusion::v2_view::{ViewError, query_grouped_pages, view_table_labelled};
use serde_json::Value;

use super::{
    DynamicMarkings, NornViewLookup, ViewObjectDescriptor, ViewScan, referenced_properties,
    view_refusal,
};
use crate::host::DevHost;
use crate::object_routes::{
    MAX_QUERY_SCAN, ObjectAccess, ObservedRow, RowVisibilityCache, SCAN_BATCH,
    grid_visibility_cached, held_marked_disclosed, locked, not_found as object_not_found,
    rows_with_sources, scan_bound_exceeded,
};
use crate::refusal::Refusal;

type Rows = Vec<serde_json::Map<String, Value>>;
type Grants<'a> = (
    &'a [norn_ir::MarkingIr],
    &'a [&'a norn_ir::MarkingId],
    &'a BTreeSet<String>,
);
type Snapshot = (u64, Option<(u64, u64)>);

pub(super) struct Reader<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    object_type: &'a str,
    visibility: RowVisibilityCache<'a, E>,
    start: Option<Snapshot>,
    cursor: Option<String>,
}

impl<'a, E: SqlEngine> Reader<'a, E> {
    pub(super) fn new(
        host: &'a DevHost<E>,
        access: &'a dyn ObjectAccess,
        actor: &'a str,
        object_type: &'a str,
    ) -> Self {
        Self {
            host,
            access,
            actor,
            object_type,
            visibility: RowVisibilityCache::new(host, access, actor),
            start: None,
            cursor: None,
        }
    }

    pub(super) fn page(&mut self, lookup: Option<&NornViewLookup>) -> Result<ViewScan, Refusal> {
        let (host, access, object_type) = (self.host, self.access, self.object_type);
        let cursor = self.cursor.as_deref();
        let (batch, batch_rev) = locked(host, access, &mut self.start, |reader| {
            if !reader.model().has_type(object_type) {
                return Err(object_not_found());
            }
            let rev = reader.database_revision().map_err(Refusal::host)?;
            let page = match lookup {
                Some(request) => Ok(reader
                    .governed_objects_by_text_key(
                        MAIN_WORLD,
                        &host.scope().key(),
                        object_type,
                        &request.key,
                    )
                    .map_err(Refusal::host)?
                    .ok_or_else(|| {
                        Refusal::invalid("expected a complete declared exact text key")
                    })?),
                None => reader.governed_objects_after(MAIN_WORLD, object_type, cursor, SCAN_BATCH),
            };
            Ok((rows_with_sources(reader, page)?, rev))
        })?;

        let exhausted = batch.len() < SCAN_BATCH;
        if let Some((last, _)) = batch.last() {
            if cursor.is_some_and(|id| last.id.as_str() <= id) {
                return Err(scan_bound_exceeded());
            }
            self.cursor = Some(last.id.clone());
        }
        let seen = grid_visibility_cached(&mut self.visibility, batch);
        let checked = held_marked_disclosed(host, access, self.actor, seen, &mut self.start)?;
        let mut rows = Vec::new();
        let mut row_keys = Vec::new();
        for observed in checked.rows {
            if let ObservedRow::Projected(identity, values, markings) = observed {
                row_keys.push((identity.id, values.version));
                rows.push((values.values, Some(markings)));
            }
        }
        Ok(ViewScan {
            rows,
            row_keys,
            exhausted,
            version: self.start.map_or(0, |(version, _)| version),
            revision: batch_rev,
        })
    }

    pub(super) fn collect(
        mut self,
        mut scan: ViewScan,
        lookup: Option<&NornViewLookup>,
    ) -> Result<ViewScan, Refusal> {
        let max = if lookup.is_some() { 1 } else { MAX_QUERY_SCAN };
        loop {
            if scan.rows.len() > max {
                return Err(scan_bound_exceeded());
            }
            if scan.exhausted {
                return Ok(scan);
            }
            let batch = self.page(lookup)?;
            if scan.revision != batch.revision {
                scan.revision = None;
            }
            scan.rows.extend(batch.rows);
            scan.row_keys.extend(batch.row_keys);
            scan.exhausted = batch.exhausted;
        }
    }

    pub(super) fn aggregate(
        mut self,
        first: ViewScan,
        view: &ViewIrV2,
        object: &ViewObjectDescriptor,
        grants: Grants<'_>,
        limit: Option<u32>,
    ) -> Result<Rows, Refusal> {
        let mut projection = Projection::new(view, object, grants);
        let clearance = projection.clearance.clone();
        let rules = std::mem::take(&mut projection.declassify_map);
        let mut pending = Some(first);
        let mut finished = false;
        let mut budget = Budget::new();
        let pages = std::iter::from_fn(|| {
            if finished {
                return None;
            }
            let batch = pending.take().map_or_else(|| self.page(None), Ok);
            Some(batch.and_then(|batch| {
                finished = batch.exhausted;
                budget.charge(&batch)?;
                let table = projection.table(view, &batch.rows)?;
                Ok((batch.version, table))
            }))
        });
        let refused = |error| view_refusal(&view.view_id, error);
        query_grouped_pages(
            view,
            &clearance,
            &rules,
            (limit, MAX_QUERY_SCAN),
            pages,
            refused,
        )?
        .json_rows()
        .map_err(refused)
    }
}

struct Budget {
    records: u32,
    bytes: u64,
}

impl Budget {
    fn new() -> Self {
        let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().question_limits();
        Self {
            records: limits.max_scanned_records,
            bytes: limits.max_scanned_bytes,
        }
    }
    fn charge(&mut self, batch: &ViewScan) -> Result<(), Refusal> {
        let count = u32::try_from(batch.rows.len()).map_err(|_overflow| scan_bound_exceeded())?;
        self.records = self
            .records
            .checked_sub(count)
            .ok_or_else(scan_bound_exceeded)?;
        for row in &batch.rows {
            let encoded = norn_ir::canonical::canonical_json_of(row)
                .map_err(|_invalid| scan_bound_exceeded())?;
            let size = u64::try_from(encoded.len()).map_err(|_overflow| scan_bound_exceeded())?;
            self.bytes = self
                .bytes
                .checked_sub(size)
                .ok_or_else(scan_bound_exceeded)?;
        }
        Ok(())
    }
}

struct Projection {
    catalog: LabelCatalog,
    unrevealable: LabelSet,
    clearance: LabelSet,
    declassify_map: BTreeMap<String, LabelSet>,
    static_row: LabelSet,
    columns: Vec<(String, CoreType, LabelSet)>,
}

impl Projection {
    fn new(
        view: &ViewIrV2,
        object: &ViewObjectDescriptor,
        (markings, clearance, declassify_rules): Grants<'_>,
    ) -> Self {
        let catalog = LabelCatalog::new(markings);
        let unrevealable = LabelSet {
            level: u8::MAX,
            bits: 0,
            overflow: BTreeSet::new(),
            local_only: true,
            integrity: norn_ir::v2::label::IntegrityLevel::Trusted,
        };
        let marked = |ids: Option<&[norn_ir::MarkingId]>| -> LabelSet {
            ids.and_then(|ids| catalog.label(ids.iter()).ok())
                .unwrap_or_else(|| unrevealable.clone())
        };
        let down_close = |base: &LabelSet| {
            markings.iter().fold(base.clone(), |acc, marking| {
                if let Ok(single) = catalog.label(std::iter::once(&marking.id))
                    && catalog.flows_to(&single, base)
                {
                    label_join(&acc, &single)
                } else {
                    acc
                }
            })
        };
        let clearance = down_close(&catalog.label(clearance.iter().copied()).unwrap_or_default());
        let mut declassify_map: BTreeMap<String, LabelSet> = BTreeMap::new();
        for rule in declassify_rules {
            if let Some((marking, _purpose)) =
                norn_checker::v2_ext::law_flow::canonical_declassify_rule(rule)
                && let Ok(base) =
                    catalog.label(std::iter::once(&norn_ir::MarkingId(marking.to_owned())))
            {
                declassify_map.insert(rule.clone(), down_close(&base));
            }
        }
        let static_row = marked(object.markings.as_deref());

        let needed = referenced_properties(view);
        let columns = object
            .properties
            .iter()
            .filter(|(name, _)| needed.contains(name.as_str()))
            .filter_map(|(name, property)| {
                Some((
                    name.clone(),
                    property.ty.clone()?,
                    catalog.join(&static_row, &marked(property.markings.as_deref())),
                ))
            })
            .collect();
        Self {
            catalog,
            unrevealable,
            clearance,
            declassify_map,
            static_row,
            columns,
        }
    }

    fn table(
        &mut self,
        view: &ViewIrV2,
        scanned: &[(norn_ir::RuntimeObject, DynamicMarkings)],
    ) -> Result<SnapshotTable, Refusal> {
        let Self {
            catalog,
            unrevealable,
            clearance,
            static_row,
            columns,
            ..
        } = self;
        let ids_to_label = |ids: &[String]| -> LabelSet {
            let parsed: Vec<norn_ir::MarkingId> =
                ids.iter().cloned().map(norn_ir::MarkingId).collect();
            catalog
                .label(&parsed)
                .unwrap_or_else(|_unknown| unrevealable.clone())
        };
        let mut row_labels = Vec::with_capacity(scanned.len());
        let mut dynamic_cols: BTreeMap<String, LabelSet> = BTreeMap::new();
        let mut raw_rows = Vec::with_capacity(scanned.len());
        for (values, dyn_markings) in scanned {
            let mut label = static_row.clone();
            match dyn_markings {
                None => label = catalog.join(&label, unrevealable),
                Some(map) => {
                    for (prop, ids) in map.iter().filter(|(_, ids)| !ids.is_empty()) {
                        let prop_label = ids_to_label(ids);
                        if prop.is_empty() || prop == "*" {
                            label = catalog.join(&label, &prop_label);
                        } else {
                            let entry = dynamic_cols.entry(prop.clone()).or_default();
                            *entry = catalog.join(entry, &prop_label);
                        }
                    }
                }
            }
            if label_flows_to(&label, clearance) {
                row_labels.push(label);
                raw_rows.push(values.clone());
            }
        }

        for (name, _, label) in columns.iter_mut() {
            if let Some(dynamic) = dynamic_cols.get(name) {
                *label = catalog.join(label, dynamic);
            }
        }
        view_table_labelled(&view.from.0, row_labels, columns, &raw_rows)
            .map_err(|error| view_refusal(&view.view_id, error))
    }
}

pub(super) fn execute(
    view: &ViewIrV2,
    object: &ViewObjectDescriptor,
    grants: Grants<'_>,
    scanned: &[(norn_ir::RuntimeObject, DynamicMarkings)],
    limit: Option<u32>,
) -> Result<Rows, Refusal> {
    let refused = |error: ViewError| view_refusal(&view.view_id, error);
    let mut projection = Projection::new(view, object, grants);
    let table = projection.table(view, scanned)?;
    let bus = ArrowSnapshotBus::new(0);
    bus.publish(1, &[table])
        .map_err(|error| refused(error.into()))?;
    bus.query_view_with_declassify(
        view,
        &projection.clearance,
        &projection.declassify_map,
        limit,
    )
    .and_then(|answered| answered.json_rows())
    .map_err(refused)
}
