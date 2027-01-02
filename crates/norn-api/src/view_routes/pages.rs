use std::collections::{BTreeMap, BTreeSet};

use norn_cell::disclosure::ReadMarkings;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::{label::LabelSet, ty::CoreType, view::ViewIrV2};
use norn_olap_datafusion::snapshot_bus::{
    ArrowSnapshotBus, SnapshotTable, label_flows_to, label_flows_to_with_catalog, label_join,
};
use norn_olap_datafusion::v2_view::{ClosedParts, PagedView, closed_parts, view_table_labelled};
use serde_json::Value;

use super::{DynamicMarkings, ViewObjectDescriptor, referenced_properties, view_refusal};
use crate::object_routes::{MAX_QUERY_SCAN, SCAN_BATCH};
use crate::refusal::Refusal;

type Rows = Vec<serde_json::Map<String, Value>>;
pub(super) type SourceRow = (norn_ir::RuntimeObject, DynamicMarkings);
pub(super) type Grants<'a> = (
    &'a [norn_ir::MarkingIr],
    &'a [&'a norn_ir::MarkingId],
    &'a BTreeSet<String>,
);

pub(super) struct PageScan<'a> {
    view: &'a ViewIrV2,
    query: PagedView<'a>,
}

impl<'a> PageScan<'a> {
    pub(super) fn new(
        view: &'a ViewIrV2,
        labels: &Labels,
        limit: Option<u32>,
    ) -> Result<Self, Refusal> {
        let query = PagedView::new(
            view,
            labels.reading.clone(),
            labels.declassify.clone(),
            limit,
            MAX_QUERY_SCAN,
        )
        .map_err(|err| view_refusal(&view.view_id, err))?;
        Ok(Self { view, query })
    }

    pub(super) fn consume(mut self, page: &ArrowSnapshotBus) -> Result<Self, Refusal> {
        self.query = self
            .query
            .consume(page)
            .map_err(|err| view_refusal(&self.view.view_id, err))?;
        Ok(self)
    }

    pub(super) fn finish(self) -> Result<Rows, Refusal> {
        self.query
            .finish()
            .and_then(|answer| answer.json_rows())
            .map_err(|err| view_refusal(&self.view.view_id, err))
    }
}

const HELD_ROWS: usize = (MAX_QUERY_SCAN / SCAN_BATCH - 1) * SCAN_BATCH;

pub(super) struct Parts<T> {
    held: usize,
    started: bool,
    rest: Vec<T>,
}

impl<T: Clone> Parts<T> {
    pub(super) const fn new(grouped: bool) -> Self {
        Self {
            held: if grouped { SCAN_BATCH } else { HELD_ROWS },
            started: false,
            rest: Vec::new(),
        }
    }

    pub(super) const fn started(&self) -> bool {
        self.started
    }

    pub(super) fn add<E>(
        &mut self,
        rows: &[T],
        last: bool,
        mut take: impl FnMut(&[T]) -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut left = rows;
        if !self.started {
            let Some((first, others)) = rows.split_at_checked(self.held) else {
                return Ok(false);
            };
            self.started = true;
            take(first)?;
            left = others;
        }
        let joined;
        if !self.rest.is_empty() {
            self.rest.extend_from_slice(left);
            if !last && self.rest.len() < SCAN_BATCH {
                return Ok(true);
            }
            joined = std::mem::take(&mut self.rest);
            left = &joined;
        }
        while let Some((part, others)) = left.split_at_checked(SCAN_BATCH) {
            take(part)?;
            left = others;
        }
        if last && !left.is_empty() {
            take(left)?;
        } else {
            self.rest = left.to_vec();
        }
        Ok(true)
    }
}

const WIDEST_SUM: usize = norn_cell::AMOUNT_BYTES + 8;

pub(super) struct Budget {
    records: usize,
    record_limit: u32,
    bytes: u64,
}

impl Budget {
    pub(super) fn new() -> Self {
        let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().question_limits();
        Self {
            records: 0,
            record_limit: limits.max_scanned_records,
            bytes: limits.max_scanned_bytes,
        }
    }

    pub(super) fn within(record_limit: u32) -> Self {
        Self {
            record_limit,
            ..Self::new()
        }
    }

    pub(super) fn charge_records(&mut self, count: usize) -> Result<(), Refusal> {
        self.records = self
            .records
            .checked_add(count)
            .ok_or_else(aggregate_bound_exceeded)?;
        if u32::try_from(self.records).is_ok_and(|total| total <= self.record_limit) {
            Ok(())
        } else {
            Err(aggregate_bound_exceeded())
        }
    }

    pub(super) fn charge_kept<'b>(
        &mut self,
        values: &norn_ir::RuntimeObject,
        sums: impl Iterator<Item = &'b String>,
        records: u64,
    ) -> Result<(), Refusal> {
        let encoded = norn_ir::canonical::canonical_json_of(values)
            .map_err(|_invalid| aggregate_bound_exceeded())?;
        let widest = sums.fold(encoded.len(), |size, name| {
            size.saturating_add(name.len()).saturating_add(WIDEST_SUM)
        });
        self.bytes = u64::try_from(widest)
            .ok()
            .and_then(|widest| widest.checked_mul(records))
            .and_then(|size| self.bytes.checked_sub(size))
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
        "the view exceeds the record, byte or group limit",
        "use a smaller collection, projection or grouping",
    )
}

#[derive(Clone)]
pub(super) struct Labels {
    catalog: LabelCatalog,
    unrevealable: LabelSet,
    allowed: LabelSet,
    reading: LabelSet,
    declassify: BTreeMap<String, LabelSet>,
    type_label: LabelSet,
    whole: LabelSet,
    types: BTreeMap<String, CoreType>,
    properties: BTreeMap<String, LabelSet>,
    key: Vec<String>,
    kept_rows: bool,
    pub(super) markings: BTreeSet<String>,
}

impl Labels {
    pub(super) fn new(
        view: &ViewIrV2,
        object: &ViewObjectDescriptor,
        (markings, clearance, declassify_rules): Grants<'_>,
        opened: bool,
        key: Option<&BTreeMap<String, String>>,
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
            ids.and_then(|ids| catalog.reading_label(ids.iter()).ok())
                .unwrap_or_else(|| unrevealable.clone())
        };
        let down_close = |base: &LabelSet| {
            markings.iter().fold(base.clone(), |acc, marking| {
                if let Ok(single) = catalog.reading_label(std::iter::once(&marking.id))
                    && catalog.flows_to(&single, base)
                {
                    label_join(&acc, &single)
                } else {
                    acc
                }
            })
        };
        let allowed = down_close(
            &catalog
                .reading_label(clearance.iter().copied())
                .unwrap_or_default(),
        );
        let reading = if opened {
            allowed.clone()
        } else {
            LabelSet::default()
        };
        let mut declassify = BTreeMap::new();
        for rule in declassify_rules {
            if let Some((marking, _purpose)) =
                norn_checker::v2_ext::law_flow::canonical_declassify_rule(rule)
                && let Ok(base) =
                    catalog.reading_label(std::iter::once(&norn_ir::MarkingId(marking.to_owned())))
            {
                declassify.insert(rule.clone(), down_close(&base));
            }
        }
        let key: Vec<String> = key.into_iter().flat_map(BTreeMap::keys).cloned().collect();
        let mut needed = referenced_properties(view);
        needed.extend(key.iter().cloned());
        let mut ids: BTreeSet<String> = object
            .markings
            .iter()
            .flatten()
            .map(|id| id.0.clone())
            .collect();
        let (mut types, mut properties) = (BTreeMap::new(), BTreeMap::new());
        for (name, property) in &object.properties {
            if !needed.contains(name) {
                continue;
            }
            let Some(ty) = property.ty.clone() else {
                continue;
            };
            ids.extend(property.markings.iter().flatten().map(|id| id.0.clone()));
            types.insert(name.clone(), ty);
            properties.insert(name.clone(), marked(property.markings.as_deref()));
        }
        let type_label = marked(object.markings.as_deref());
        Self {
            catalog,
            unrevealable,
            allowed,
            reading,
            declassify,
            whole: type_label.clone(),
            type_label,
            types,
            properties,
            key,
            kept_rows: false,
            markings: ids,
        }
    }

    pub(super) fn with_identity(
        mut self,
        object: &ViewObjectDescriptor,
        identity: &BTreeSet<String>,
    ) -> Self {
        for property in identity
            .iter()
            .filter_map(|name| object.properties.get(name))
        {
            let label = property
                .markings
                .as_ref()
                .and_then(|ids| self.catalog.reading_label(ids.iter()).ok())
                .unwrap_or_else(|| self.unrevealable.clone());
            self.type_label = self.catalog.join(&self.type_label, &label);
            self.markings
                .extend(property.markings.iter().flatten().map(|id| id.0.clone()));
        }
        self.whole = self.type_label.clone();
        self
    }

    pub(super) fn with_kept_rows(mut self) -> Self {
        let name = norn_olap_datafusion::v2_view::KEPT_ROW;
        let ty = CoreType::Int(norn_ir::v2::ty::IntRange {
            lo: 0,
            hi: i64::MAX,
        });
        self.types.insert(name.to_owned(), ty);
        self.properties.insert(name.to_owned(), LabelSet::default());
        self.kept_rows = true;
        self
    }

    pub(super) const fn grants(&self) -> (&LabelSet, &BTreeMap<String, LabelSet>) {
        (&self.reading, &self.declassify)
    }

    fn label_of<'b>(&self, ids: impl IntoIterator<Item = &'b String>) -> LabelSet {
        let parsed: Vec<norn_ir::MarkingId> =
            ids.into_iter().cloned().map(norn_ir::MarkingId).collect();
        self.catalog
            .reading_label(&parsed)
            .unwrap_or_else(|_unknown| self.unrevealable.clone())
    }

    fn row_label(&self, markings: Option<&ReadMarkings>) -> LabelSet {
        markings.map_or_else(
            || self.unrevealable.clone(),
            |markings| {
                self.catalog
                    .join(&self.type_label, &self.label_of(markings.deciding()))
            },
        )
    }

    fn shows(&self, row_label: &LabelSet) -> bool {
        label_flows_to_with_catalog(row_label, &self.allowed, &self.catalog)
    }

    fn name<'b>(&mut self, ids: impl IntoIterator<Item = &'b String>) {
        for id in ids {
            if !self.markings.contains(id) {
                self.markings.insert(id.clone());
            }
        }
    }

    pub(super) fn absorb(&mut self, rows: &[SourceRow]) -> bool {
        let mut changed = false;
        for (_, markings) in rows {
            let row_label = self.row_label(markings.as_ref());
            if !self.shows(&row_label) {
                continue;
            }
            let whole = self.catalog.join(&self.whole, &row_label);
            changed |= whole != self.whole;
            self.whole = whole;
            let Some(markings) = markings else { continue };
            self.name(markings.deciding());
            for (name, ids) in markings.by_field() {
                if ids.is_empty() {
                    continue;
                }
                let label = self.label_of(ids);
                let Some(held) = self.properties.get_mut(name) else {
                    continue;
                };
                let joined = self.catalog.join(held, &label);
                changed |= joined != *held;
                *held = joined;
                self.name(ids);
            }
        }
        changed
    }

    fn closed_to(&self, view: &ViewIrV2, clearance: &LabelSet) -> Result<ClosedParts, Refusal> {
        let labels: BTreeMap<PropertyId, LabelSet> = self
            .properties
            .iter()
            .map(|(name, label)| {
                (
                    PropertyId(name.clone()),
                    self.catalog.join(label, &self.whole),
                )
            })
            .collect();
        let hidden =
            |label: &LabelSet| !label_flows_to_with_catalog(label, clearance, &self.catalog);
        let mut closed = closed_parts(view, &labels, clearance, &self.catalog, &self.declassify)
            .map_err(|error| view_refusal(&view.view_id, error))?;
        closed.rows |= hidden(&self.whole)
            || self
                .key
                .iter()
                .any(|property| self.properties.get(property).is_none_or(hidden));
        Ok(closed)
    }

    pub(super) fn closed(&self, view: &ViewIrV2) -> Result<ClosedParts, Refusal> {
        self.closed_to(view, &self.reading)
    }

    pub(super) fn may_open(&self, view: &ViewIrV2) -> Result<bool, Refusal> {
        self.closed_to(view, &self.allowed)
            .map(|closed| closed == ClosedParts::default())
    }

    pub(super) fn table(
        &self,
        view: &ViewIrV2,
        scanned: &[SourceRow],
        budget: &mut Budget,
    ) -> Result<SnapshotTable, Refusal> {
        let mut needed = referenced_properties(view);
        if self.kept_rows {
            needed.insert(norn_olap_datafusion::v2_view::KEPT_ROW.to_owned());
        }
        let columns: Vec<(String, CoreType, LabelSet)> = self
            .types
            .iter()
            .filter(|(name, _)| needed.contains(name.as_str()))
            .filter_map(|(name, ty)| {
                let label = self.properties.get(name)?;
                Some((
                    name.clone(),
                    ty.clone(),
                    self.catalog.join(label, &self.whole),
                ))
            })
            .collect();
        let mut row_labels = Vec::with_capacity(scanned.len());
        let mut raw_rows = Vec::with_capacity(scanned.len());
        for (values, markings) in scanned {
            let label = self.row_label(markings.as_ref());
            if self.shows(&label) {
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
        budget.charge_projection(&columns, &raw_rows, &self.reading, Some(&self.catalog))?;
        view_table_labelled(&view.from.0, row_labels, &columns, &raw_rows)
            .map_err(|error| view_refusal(&view.view_id, error))
    }

    pub(super) fn read(
        &self,
        view: &ViewIrV2,
        page: &ArrowSnapshotBus,
        limit: Option<u32>,
    ) -> Result<Rows, Refusal> {
        page.query_view_with_declassify(view, &self.reading, &self.declassify, limit)
            .and_then(|answered| answered.json_rows())
            .map_err(|error| view_refusal(&view.view_id, error))
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, CoreType, HELD_ROWS, LabelSet, MAX_QUERY_SCAN, Parts, SCAN_BATCH};
    use hegel::generators as gs;
    use norn_ir::{RuntimeObject, RuntimeValue};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[hegel::test(crate::hegel_cases(64))]
    fn a_kept_row_costs_at_least_what_its_records_cost(tc: hegel::TestCase) {
        let text = CoreType::Text { max_bytes: 128 };
        let columns =
            ["label", "price"].map(|name| (name.to_owned(), text.clone(), LabelSet::default()));
        let mut kept = BTreeMap::<String, (RuntimeObject, u64)>::new();
        let mut rows = Vec::new();
        for priced in tc.draw(gs::vecs(gs::booleans()).max_size(12)) {
            let label = tc.draw(gs::from_regex("[a\"\u{e9}]{0,3}"));
            let price = tc.draw(gs::from_regex("-[0-9]{30}\\.[0-9]{8}"));
            let mut row =
                RuntimeObject::from([("label".to_owned(), RuntimeValue::from(label.as_str()))]);
            let (_, records) = kept.entry(label).or_insert_with(|| (row.clone(), 0));
            *records = records.saturating_add(1);
            if priced {
                row.insert("price".to_owned(), RuntimeValue::from(price.as_str()));
            }
            rows.push(row);
        }
        let (mut scan, mut tally) = (Budget::new(), Budget::new());
        let read = scan.charge_projection(&columns, &rows, &LabelSet::default(), None);
        assert!(read.is_ok());
        for (values, records) in kept.values() {
            assert!(
                tally
                    .charge_kept(values, ["price".to_owned()].iter(), *records)
                    .is_ok()
            );
        }
        assert!(tally.bytes <= scan.bytes);
        tally.bytes = 0;
        let refused = tally.charge_kept(&RuntimeObject::new(), std::iter::empty(), 1);
        assert!(refused.is_err_and(|refusal| refusal.status == 413));
    }

    fn parts(grouped: bool, pages: &[usize]) -> (Vec<Vec<usize>>, Vec<usize>) {
        let (mut parts, mut taken) = (Parts::new(grouped), Vec::new());
        let (mut rows, mut next) = (Vec::new(), 0_usize);
        for (page, shown) in pages.iter().enumerate() {
            let end = next.saturating_add(*shown);
            rows.extend(next..end);
            next = end;
            assert!(rows.len() <= MAX_QUERY_SCAN);
            let last = page.saturating_add(1) == pages.len();
            let added = parts.add(&rows, last, |part| {
                taken.push(part.to_vec());
                Ok::<_, std::convert::Infallible>(())
            });
            assert_eq!(added, Ok(parts.started()));
            if parts.started() {
                rows.clear();
            }
        }
        (taken, rows)
    }

    #[hegel::test(crate::hegel_cases(128))]
    fn rows_are_divided_by_their_number_alone(tc: hegel::TestCase) {
        let grouped = tc.draw(gs::booleans());
        let pages = if tc.draw(gs::booleans()) { 4 } else { 60 };
        let fewest = tc.draw(crate::ints(0_usize, SCAN_BATCH));
        let pages: Vec<usize> = (0..tc.draw(crate::ints(1_usize, pages)))
            .map(|_| tc.draw(crate::ints(fewest, SCAN_BATCH)))
            .collect();
        let rows = pages.iter().sum::<usize>();
        let (full, rest) = (rows / SCAN_BATCH, rows % SCAN_BATCH);
        let even: Vec<usize> = std::iter::repeat_n(SCAN_BATCH, full)
            .chain([rest])
            .collect();
        let divided = parts(grouped, &pages);
        assert_eq!(divided, parts(grouped, &even), "{pages:?}");
        let (taken, held) = divided;
        assert!(taken.iter().flatten().chain(&held).copied().eq(0..rows));
        assert!(taken.is_empty() || held.is_empty());
        assert_eq!(
            taken.is_empty(),
            rows < if grouped { SCAN_BATCH } else { HELD_ROWS }
        );
    }

    #[test]
    fn aggregate_record_and_projected_byte_limits_are_inclusive()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut budget = Budget::new();
        let limit = norn_ir::ResourceLimitProfile::norn_limits_v1().question_limits();
        assert_eq!(limit.max_scanned_records, 100_000);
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
