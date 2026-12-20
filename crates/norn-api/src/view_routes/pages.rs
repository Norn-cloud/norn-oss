use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::v2::{label::LabelSet, ty::CoreType, view::ViewIrV2};
use norn_olap_datafusion::snapshot_bus::{
    ArrowSnapshotBus, SnapshotTable, label_flows_to, label_flows_to_with_catalog, label_join,
};
use norn_olap_datafusion::v2_view::{GroupedView, ViewError, view_table_labelled};
use serde_json::Value;

use super::{DynamicMarkings, ViewObjectDescriptor, referenced_properties, view_refusal};
use crate::object_routes::MAX_QUERY_SCAN;
use crate::refusal::Refusal;

type Rows = Vec<serde_json::Map<String, Value>>;
pub(super) type SourceRow = (norn_ir::RuntimeObject, DynamicMarkings);
type Grants<'a> = (
    &'a [norn_ir::MarkingIr],
    &'a [&'a norn_ir::MarkingId],
    &'a BTreeSet<String>,
);
pub(super) struct Aggregate<'a> {
    view: &'a ViewIrV2,
    projection: Projection,
    budget: Budget,
    grouped: GroupedView<'a>,
}

impl<'a> Aggregate<'a> {
    pub(super) fn new(
        view: &'a ViewIrV2,
        object: &ViewObjectDescriptor,
        grants: Grants<'_>,
        limit: Option<u32>,
    ) -> Result<Self, Refusal> {
        let mut projection = Projection::new(view, object, grants);
        let grouped = GroupedView::new(
            view,
            projection.clearance.clone(),
            std::mem::take(&mut projection.declassify_map),
            limit,
            MAX_QUERY_SCAN,
        )
        .map_err(|err| view_refusal(&view.view_id, err))?;
        Ok(Self {
            view,
            projection,
            budget: Budget::new(),
            grouped,
        })
    }

    pub(super) fn consume(
        mut self,
        rows: &[SourceRow],
        examined: usize,
        publish_page: impl FnOnce(SnapshotTable) -> Result<ArrowSnapshotBus, Refusal>,
    ) -> Result<Self, Refusal> {
        self.budget.charge_records(examined)?;
        let table = self
            .projection
            .table(self.view, rows, Some(&mut self.budget))?;
        self.grouped = self
            .grouped
            .consume(&publish_page(table)?)
            .map_err(|err| view_refusal(&self.view.view_id, err))?;
        Ok(self)
    }

    pub(super) fn finish(self) -> Result<Rows, Refusal> {
        self.grouped
            .finish()
            .and_then(|answer| answer.json_rows())
            .map_err(|err| view_refusal(&self.view.view_id, err))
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
    fn charge_records(&mut self, count: usize) -> Result<(), Refusal> {
        let count = u32::try_from(count).map_err(|_overflow| aggregate_bound_exceeded())?;
        self.records = self
            .records
            .checked_sub(count)
            .ok_or_else(aggregate_bound_exceeded)?;
        Ok(())
    }

    fn charge_projection(
        &mut self,
        columns: &[(String, CoreType, LabelSet)],
        rows: &[norn_ir::RuntimeObject],
        clearance: &LabelSet,
        catalog: Option<&LabelCatalog>,
    ) -> Result<(), Refusal> {
        let readable = columns
            .iter()
            .filter(|(_, _, label)| match catalog {
                Some(catalog) => label_flows_to_with_catalog(label, clearance, catalog),
                None => label_flows_to(label, clearance),
            })
            .map(|(name, _, _)| name)
            .collect::<Vec<_>>();
        for row in rows {
            let visible: BTreeMap<_, _> = readable
                .iter()
                .filter_map(|&name| row.get(name).map(|value| (name, value)))
                .collect();
            let encoded = norn_ir::canonical::canonical_json_of(&visible)
                .map_err(|_invalid| aggregate_bound_exceeded())?;
            let size =
                u64::try_from(encoded.len()).map_err(|_overflow| aggregate_bound_exceeded())?;
            self.bytes = self
                .bytes
                .checked_sub(size)
                .ok_or_else(aggregate_bound_exceeded)?;
        }
        Ok(())
    }
}

pub(super) fn aggregate_bound_exceeded() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "object.scan_bound_exceeded",
        "the aggregate exceeds the scan or group limit",
        "use a smaller collection or a more compact grouping",
    )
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
        budget: Option<&mut Budget>,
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
            if label_flows_to_with_catalog(&label, clearance, catalog) {
                row_labels.push(label);
                raw_rows.push(
                    columns
                        .iter()
                        .filter_map(|(name, _, _)| {
                            values.get(name).map(|value| (name.clone(), value.clone()))
                        })
                        .collect(),
                );
            }
        }

        for (name, _, label) in columns.iter_mut() {
            if let Some(dynamic) = dynamic_cols.get(name) {
                *label = catalog.join(label, dynamic);
            }
        }
        if let Some(budget) = budget {
            budget.charge_projection(columns, &raw_rows, clearance, Some(catalog))?;
        }
        view_table_labelled(&view.from.0, row_labels, columns, &raw_rows)
            .map_err(|error| view_refusal(&view.view_id, error))
    }
}

pub(super) fn read(
    view: &ViewIrV2,
    object: &ViewObjectDescriptor,
    grants: Grants<'_>,
    scanned: &[SourceRow],
    limit: Option<u32>,
    publish_page: impl FnOnce(SnapshotTable) -> Result<ArrowSnapshotBus, Refusal>,
) -> Result<Rows, Refusal> {
    let refused = |error: ViewError| view_refusal(&view.view_id, error);
    let mut projection = Projection::new(view, object, grants);
    let table = projection.table(view, scanned, None)?;
    publish_page(table)?
        .query_view_with_declassify(
            view,
            &projection.clearance,
            &projection.declassify_map,
            limit,
        )
        .and_then(|answered| answered.json_rows())
        .map_err(refused)
}

#[cfg(test)]
mod tests {
    use super::{Budget, CoreType, LabelSet};
    use serde_json::json;

    #[test]
    fn aggregate_record_and_projected_byte_limits_are_inclusive()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut budget = Budget::new();
        let limit = norn_ir::ResourceLimitProfile::norn_limits_v1().question_limits();
        budget
            .charge_records(usize::try_from(limit.max_scanned_records)?)
            .map_err(|e| e.code)?;
        assert!(budget.charge_records(1).is_err_and(|e| e.status == 413));
        let clear = LabelSet::default();
        let marked = LabelSet {
            level: 1,
            ..LabelSet::default()
        };
        let text = CoreType::Text { max_bytes: 128 };
        let fields = [
            ("a".to_owned(), text.clone(), clear.clone()),
            ("b".to_owned(), text, marked),
        ];
        let rows = [serde_json::from_value(
            json!({"a":"é","b":"protected","c":"unselected"}),
        )?];
        budget.bytes = u64::try_from(r#"{"a":"é"}"#.len())?;
        budget
            .charge_projection(&fields, &rows, &clear, None)
            .map_err(|e| e.code)?;
        assert_eq!(budget.bytes, 0);
        assert!(
            budget
                .charge_projection(&fields, &rows, &clear, None)
                .is_err_and(|e| e.status == 413)
        );
        Ok(())
    }
}
