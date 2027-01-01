use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::scaled_quotient::{Rounding, rounded_quotient};
use norn_core::{Dec, MAX_SCALE};
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AVG_MIN_SCALE, AggFn, ViewColumn, ViewIrV2, ViewValue};

use super::{
    Cell, Prepared, Row, ViewError, ViewRows, decimal_of, finish, mismatch, output, unwrap_option,
    validate_limit,
};
use crate::snapshot_bus::{ArrowSnapshotBus, label_join};

pub(super) fn avg_target_scale(ty: &CoreType, name: &str) -> Result<u8, ViewError> {
    let (inner, optional) = unwrap_option(ty);
    let Some(decimal) = decimal_of(inner) else {
        return Err(mismatch(name, "an average requires a decimal column"));
    };
    if !optional
        || !(AVG_MIN_SCALE..=MAX_SCALE).contains(&decimal.scale)
        || decimal.rounding != Some(norn_ir::Rounding::HalfEven)
    {
        return Err(mismatch(
            name,
            "an average requires a decimal scale between 6 and 28",
        ));
    }
    Ok(decimal.scale)
}

fn exact_avg(
    sum: i128,
    count: u64,
    source_scale: u8,
    target_scale: u8,
    name: &str,
) -> Result<Cell, ViewError> {
    let overflow = || mismatch(name, "an exact average past the representable range");
    if target_scale != source_scale.max(AVG_MIN_SCALE) || source_scale > MAX_SCALE {
        return Err(mismatch(
            name,
            "an average scale inconsistent with its input",
        ));
    }
    let digits = u32::from(target_scale.saturating_sub(source_scale));
    let divisor = i128::from(count);
    let rounded =
        |n| rounded_quotient(Rounding::HalfEven, n, divisor).map_err(|_refusal| overflow());
    let mantissa = if digits == 0 {
        rounded(sum)?
    } else {
        let factor = 10_i128.checked_pow(digits).ok_or_else(overflow)?;
        let whole = sum
            .checked_div(divisor)
            .and_then(|v| v.checked_mul(factor))
            .ok_or_else(overflow)?;
        let rest = sum
            .checked_rem(divisor)
            .and_then(|v| v.checked_mul(factor))
            .ok_or_else(overflow)?;
        whole.checked_add(rounded(rest)?).ok_or_else(overflow)?
    };
    let dec = Dec::new(mantissa, target_scale).ok_or_else(overflow)?;
    Ok(Cell::Dec(dec.mantissa(), dec.scale()))
}

pub const KEPT_ROW: &str = "__norn_kept_row";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptTotal {
    pub records: u64,
    pub present: u64,
    pub sum: Option<i128>,
    pub scale: Option<u8>,
}

impl KeptTotal {
    fn settled(self, name: &str) -> Result<Total, ViewError> {
        let sum = self
            .sum
            .ok_or_else(|| mismatch(name, "an aggregate past the representable range"))?;
        Ok(Total {
            sum,
            count: self.present,
            scale: self.scale.filter(|_| self.present != 0),
        })
    }
}

#[derive(Default)]
struct Total {
    sum: i128,
    count: u64,
    scale: Option<u8>,
}

impl Total {
    fn observe(&mut self, value: &Cell, name: &str) -> Result<(), ViewError> {
        let (mantissa, scale) = match value {
            Cell::Int(number) => (i128::from(*number), None),
            Cell::Dec(number, scale) => (*number, Some(*scale)),
            Cell::Null | Cell::Bool(_) | Cell::Text(_) | Cell::Date(_) | Cell::Instant(_) => {
                return Err(mismatch(name, "a non-numeric value in a numeric aggregate"));
            }
        };
        if self.count != 0 && self.scale != scale {
            return Err(mismatch(name, "mixed scales in a numeric aggregate"));
        }
        let overflow = || mismatch(name, "an aggregate past the representable range");
        self.sum = self.sum.checked_add(mantissa).ok_or_else(overflow)?;
        self.count = self.count.checked_add(1).ok_or_else(overflow)?;
        self.scale = scale;
        Ok(())
    }
}

enum Reduction {
    Count(i64),
    Sum(Total),
    Avg(Total, u8),
    Min(Cell),
    Max(Cell),
}

impl Reduction {
    fn new(fun: AggFn, column: &ViewColumn) -> Result<Self, ViewError> {
        Ok(match fun {
            AggFn::Count => Self::Count(0),
            AggFn::Sum => Self::Sum(Total::default()),
            AggFn::Avg => Self::Avg(
                Total::default(),
                avg_target_scale(&column.ty, &column.name)?,
            ),
            AggFn::Min => Self::Min(Cell::Null),
            AggFn::Max => Self::Max(Cell::Null),
        })
    }

    fn observe(&mut self, cell: Option<&Cell>, name: &str) -> Result<(), ViewError> {
        let overflow = || mismatch(name, "an aggregate past the representable range");
        match (self, cell) {
            (Self::Count(rows), _) => {
                *rows = rows.checked_add(1).ok_or_else(overflow)?;
            }
            (Self::Avg(_, _), None | Some(Cell::Null)) => {
                return Err(mismatch(name, "a missing required average input"));
            }
            (_, None | Some(Cell::Null)) => {}
            (Self::Min(current), Some(value)) => {
                if *current == Cell::Null || *value < *current {
                    current.clone_from(value);
                }
            }
            (Self::Max(current), Some(value)) => {
                if *current == Cell::Null || *value > *current {
                    current.clone_from(value);
                }
            }
            (Self::Sum(total) | Self::Avg(total, _), Some(value)) => total.observe(value, name)?,
        }
        Ok(())
    }

    fn result(&self, name: &str) -> Result<Cell, ViewError> {
        match self {
            Self::Count(rows) => Ok(Cell::Int(*rows)),
            Self::Sum(total) => match total.scale {
                Some(scale) => Ok(Cell::Dec(total.sum, scale)),
                None => i64::try_from(total.sum)
                    .map(Cell::Int)
                    .map_err(|_big| mismatch(name, "an exact sum past the representable range")),
            },
            Self::Avg(total, scale) => {
                if total.count == 0 {
                    Ok(Cell::Null)
                } else {
                    exact_avg(
                        total.sum,
                        total.count,
                        total.scale.unwrap_or(0),
                        *scale,
                        name,
                    )
                }
            }
            Self::Min(value) | Self::Max(value) => Ok(value.clone()),
        }
    }
}

pub(super) struct Group {
    first: Option<Row>,
    reductions: BTreeMap<usize, Reduction>,
}

impl Group {
    fn new(view: &ViewIrV2) -> Result<Self, ViewError> {
        let reductions = view
            .select
            .iter()
            .enumerate()
            .filter_map(|(index, column)| {
                if let ViewValue::Aggregate { fun, .. } = &column.value {
                    Some(Reduction::new(*fun, column).map(|reduction| (index, reduction)))
                } else {
                    None
                }
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        Ok(Self {
            first: None,
            reductions,
        })
    }

    fn push(&mut self, view: &ViewIrV2, row: Row) -> Result<(), ViewError> {
        for (index, reduction) in &mut self.reductions {
            let Some(column) = view.select.get(*index) else {
                return Err(mismatch("aggregate", "a missing output column"));
            };
            let ViewValue::Aggregate { path, .. } = &column.value else {
                return Err(mismatch(&column.name, "a missing aggregate"));
            };
            let value = path.as_ref().and_then(|path| row.get(&path.property));
            reduction.observe(value, &column.name)?;
        }
        self.first.get_or_insert(row);
        Ok(())
    }

    pub(super) fn result(&self, index: usize, name: &str) -> Result<Cell, ViewError> {
        self.reductions
            .get(&index)
            .ok_or_else(|| mismatch(name, "a missing aggregate"))?
            .result(name)
    }
}

fn group_key(view: &ViewIrV2, row: &Row) -> Vec<Cell> {
    view.group_by
        .iter()
        .map(|property| row.get(property).cloned().unwrap_or(Cell::Null))
        .collect()
}

pub(super) struct Groups {
    groups: BTreeMap<Vec<Cell>, Group>,
    limit: usize,
}

impl Groups {
    pub(super) fn new(view: &ViewIrV2, limit: usize) -> Result<Self, ViewError> {
        if limit == 0 {
            return Err(ViewError::GroupLimit);
        }
        let mut groups = BTreeMap::new();
        if view.group_by.is_empty() {
            groups.insert(Vec::new(), Group::new(view)?);
        }
        Ok(Self { groups, limit })
    }

    pub(super) fn extend(&mut self, view: &ViewIrV2, rows: Vec<Row>) -> Result<(), ViewError> {
        for row in rows {
            let key = group_key(view, &row);
            if self.groups.len() >= self.limit && !self.groups.contains_key(&key) {
                return Err(ViewError::GroupLimit);
            }
            let group = match self.groups.entry(key) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(Group::new(view)?),
            };
            group.push(view, row)?;
        }
        Ok(())
    }

    pub(super) fn project(self, plan: &Prepared<'_>) -> Result<Vec<Vec<Cell>>, ViewError> {
        let empty = Row::new();
        let mut scratch = norn_core::EvalScratch::new();
        self.groups
            .into_values()
            .map(|group| {
                let first = group.first.as_ref().unwrap_or(&empty);
                output(plan.view, &plan.computed, first, Some(&group), &mut scratch)
            })
            .collect()
    }
}

fn aggregate_of(view: &ViewIrV2, index: usize) -> Result<(&str, Option<&str>), ViewError> {
    match view.select.get(index) {
        Some(ViewColumn {
            name,
            value: ViewValue::Aggregate { path, .. },
            ..
        }) => Ok((name, path.as_ref().map(|path| path.property.as_str()))),
        Some(_) | None => Err(mismatch("aggregate", "a missing output column")),
    }
}

struct KeptGroup {
    group: Group,
    rows: BTreeSet<usize>,
}

impl KeptGroup {
    fn new(view: &ViewIrV2) -> Result<Self, ViewError> {
        Ok(Self {
            group: Group::new(view)?,
            rows: BTreeSet::new(),
        })
    }

    fn push(&mut self, view: &ViewIrV2, row: Row) -> Result<(), ViewError> {
        let at = match row.get(&PropertyId(KEPT_ROW.to_owned())) {
            Some(Cell::Int(at)) => usize::try_from(*at).ok(),
            _ => None,
        };
        let at = at.ok_or(ViewError::Kept("a missing kept row"))?;
        if !self.rows.insert(at) {
            return Err(ViewError::Kept("a repeated kept row"));
        }
        for (index, reduction) in &mut self.group.reductions {
            if matches!(reduction, Reduction::Min(_) | Reduction::Max(_)) {
                let (name, property) = aggregate_of(view, *index)?;
                let value = property.and_then(|name| row.get(&PropertyId(name.to_owned())));
                reduction.observe(value, name)?;
            }
        }
        self.group.first.get_or_insert(row);
        Ok(())
    }

    fn settled(
        mut self,
        view: &ViewIrV2,
        total: &impl Fn(Option<&str>, &BTreeSet<usize>) -> Option<KeptTotal>,
    ) -> Result<Group, ViewError> {
        for (index, reduction) in &mut self.group.reductions {
            let (name, property) = aggregate_of(view, *index)?;
            let kept = |property| {
                total(property, &self.rows).ok_or(ViewError::Kept("a missing kept total"))
            };
            match reduction {
                Reduction::Count(records) => {
                    *records = i64::try_from(kept(None)?.records).map_err(|_big| {
                        mismatch(name, "an aggregate past the representable range")
                    })?;
                }
                Reduction::Sum(sum) => *sum = kept(property)?.settled(name)?,
                Reduction::Avg(sum, _) => {
                    let kept = kept(property)?;
                    if kept.present != kept.records {
                        return Err(mismatch(name, "a missing required average input"));
                    }
                    *sum = kept.settled(name)?;
                }
                Reduction::Min(_) | Reduction::Max(_) => {}
            }
        }
        Ok(self.group)
    }
}

pub fn query_kept_view(
    (view, bus): (&ViewIrV2, &ArrowSnapshotBus),
    (clearance, declassify): (&LabelSet, &BTreeMap<String, LabelSet>),
    (limit, retention_limit): (Option<u32>, usize),
    total: impl Fn(Option<&str>, &BTreeSet<usize>) -> Option<KeptTotal>,
) -> Result<ViewRows, ViewError> {
    let admitted = super::cached_view_plan(view)?;
    let limit = validate_limit(view, limit)?;
    if retention_limit == 0 {
        return Err(ViewError::GroupLimit);
    }
    let mut plan = Prepared::from_parts(view, admitted.read_properties())?;
    plan.properties.insert(PropertyId(KEPT_ROW.to_owned()));
    let (version, label, rows) = plan.rows(bus, bus.scope_key(), clearance, declassify)?;
    let mut groups = BTreeMap::new();
    if view.group_by.is_empty() {
        groups.insert(Vec::new(), KeptGroup::new(view)?);
    }
    for row in rows {
        let key = group_key(view, &row);
        if groups.len() >= retention_limit && !groups.contains_key(&key) {
            return Err(ViewError::GroupLimit);
        }
        match groups.entry(key) {
            Entry::Occupied(entry) => entry.into_mut().push(view, row)?,
            Entry::Vacant(entry) => entry.insert(KeptGroup::new(view)?).push(view, row)?,
        }
    }
    let groups = groups
        .into_iter()
        .map(|(key, group)| Ok((key, group.settled(view, &total)?)))
        .collect::<Result<_, ViewError>>()?;
    let rows = Groups {
        groups,
        limit: retention_limit,
    }
    .project(&plan)?;
    finish(view, admitted.order_keys(), rows, limit, version, label)
}

enum Accumulator {
    Grouped(Groups),
    Rows { best: Vec<Vec<Cell>>, bound: usize },
}

pub struct PagedView<'a> {
    plan: Prepared<'a>,
    order_keys: Vec<(usize, norn_ir::v2::view::SortDirection)>,
    accumulator: Accumulator,
    clearance: LabelSet,
    declassify: BTreeMap<String, LabelSet>,
    limit: u32,
    snapshot: Option<(String, u64, LabelSet)>,
}

impl<'a> PagedView<'a> {
    pub fn new(
        view: &'a ViewIrV2,
        clearance: LabelSet,
        declassify: BTreeMap<String, LabelSet>,
        limit: Option<u32>,
        retention_limit: usize,
    ) -> Result<Self, ViewError> {
        let admitted = super::cached_view_plan(view)?;
        let limit = validate_limit(view, limit)?;
        let accumulator = if admitted.is_grouped() {
            Accumulator::Grouped(Groups::new(view, retention_limit)?)
        } else {
            Accumulator::Rows {
                best: Vec::new(),
                bound: retention_limit,
            }
        };
        Ok(Self {
            plan: Prepared::from_parts(view, admitted.read_properties())?,
            order_keys: admitted.order_keys().to_vec(),
            accumulator,
            clearance,
            declassify,
            limit,
            snapshot: None,
        })
    }

    pub fn from_admitted(
        admitted: &'a norn_checker::AdmittedViewPlan,
        clearance: LabelSet,
        declassify: BTreeMap<String, LabelSet>,
        limit: Option<u32>,
        retention_limit: usize,
    ) -> Result<Self, ViewError> {
        let view = admitted.view();
        let limit = validate_limit(view, limit)?;
        let accumulator = if admitted.is_grouped() {
            Accumulator::Grouped(Groups::new(view, retention_limit)?)
        } else {
            Accumulator::Rows {
                best: Vec::new(),
                bound: retention_limit,
            }
        };
        Ok(Self {
            plan: Prepared::from_plan(admitted)?,
            order_keys: admitted.order_keys().to_vec(),
            accumulator,
            clearance,
            declassify,
            limit,
            snapshot: None,
        })
    }

    pub fn consume(mut self, bus: &ArrowSnapshotBus) -> Result<Self, ViewError> {
        let scope = bus.scope_key();
        if self
            .snapshot
            .as_ref()
            .is_some_and(|(key, _, _)| key != scope)
        {
            return Err(ViewError::Contract("view scope changed".into()));
        }
        let (version, label, rows) =
            self.plan
                .rows(bus, scope, &self.clearance, &self.declassify)?;
        if let Some((_, pinned, prior)) = &mut self.snapshot {
            if *pinned != version {
                return Err(ViewError::Contract("view snapshot changed".into()));
            }
            *prior = label_join(prior, &label);
        } else {
            self.snapshot = Some((scope.to_owned(), version, label));
        }
        let view = self.plan.view;
        match &mut self.accumulator {
            Accumulator::Grouped(groups) => groups.extend(view, rows)?,
            Accumulator::Rows { best, bound } => {
                let mut scratch = norn_core::EvalScratch::new();
                for row in &rows {
                    best.push(output(view, &self.plan.computed, row, None, &mut scratch)?);
                }
                super::retain_page(&self.order_keys, best, self.limit);
                if best.len() > *bound {
                    return Err(ViewError::GroupLimit);
                }
            }
        }
        Ok(self)
    }

    pub fn finish(self) -> Result<ViewRows, ViewError> {
        let (_, version, label) = self
            .snapshot
            .ok_or_else(|| ViewError::Contract("missing source snapshot".into()))?;
        let rows = match self.accumulator {
            Accumulator::Grouped(groups) => groups.project(&self.plan)?,
            Accumulator::Rows { best, .. } => best,
        };
        finish(
            self.plan.view,
            &self.order_keys,
            rows,
            self.limit,
            version,
            label,
        )
    }
}

#[cfg(test)]
mod tests {
    use norn_core::Dec;
    use norn_ir::v2::ty::{CoreType, IntRange, widest_decimal};
    use norn_ir::v2::view::{AggFn, ViewColumn, ViewValue};

    use super::{AVG_MIN_SCALE, Cell, Reduction, ViewError, avg_target_scale, exact_avg};

    fn format_cell(cell: &Cell) -> Result<String, ViewError> {
        let Cell::Dec(mantissa, scale) = *cell else {
            return Err(ViewError::Contract("expected decimal cell".into()));
        };
        Dec::new(mantissa, scale)
            .map(|dec| format!("{dec}"))
            .ok_or_else(|| ViewError::Contract("invalid decimal".into()))
    }

    fn avg_column(scale: u8) -> ViewColumn {
        ViewColumn {
            name: "avg_val".into(),
            currency_source: None,
            ty: norn_ir::v2::view::average_type(scale, None).unwrap_or(CoreType::Bool),
            value: ViewValue::Aggregate {
                fun: AggFn::Avg,
                path: None,
            },
        }
    }

    #[test]
    fn exact_avg_handles_half_even_ties_and_negative_fractions() -> Result<(), ViewError> {
        let cases = [
            (1_i128, 2_u64, 0_u8, 6_u8, "0.500000"),
            (1, 3, 0, 6, "0.333333"),
            (2, 3, 0, 6, "0.666667"),
            (-1, 3, 0, 6, "-0.333333"),
            (-2, 3, 0, 6, "-0.666667"),
            (1, 2_000_000, 0, 6, "0.000000"),
            (-1, 2_000_000, 0, 6, "0.000000"),
            (3, 2_000_000, 0, 6, "0.000002"),
            (-3, 2_000_000, 0, 6, "-0.000002"),
            (5, 2_000_000, 0, 6, "0.000002"),
            (-5, 2_000_000, 0, 6, "-0.000002"),
            (7, 2_000_000, 0, 6, "0.000004"),
            (-7, 2_000_000, 0, 6, "-0.000004"),
            (3, 2, 6, 6, "0.000002"),
            (5, 2, 6, 6, "0.000002"),
            (-3, 2, 6, 6, "-0.000002"),
            (-5, 2, 6, 6, "-0.000002"),
            (3, 2, 8, 8, "0.00000002"),
            (5, 2, 8, 8, "0.00000002"),
            (4, 3, 8, 8, "0.00000001"),
            (5, 3, 8, 8, "0.00000002"),
            (
                i128::from(i64::MAX).saturating_mul(2),
                2,
                0,
                6,
                "9223372036854775807.000000",
            ),
            (
                i128::from(i64::MIN).saturating_mul(2),
                2,
                0,
                6,
                "-9223372036854775808.000000",
            ),
        ];
        for (sum, count, source_scale, target_scale, expected) in cases {
            let cell = exact_avg(sum, count, source_scale, target_scale, "avg")?;
            assert_eq!(format_cell(&cell)?, expected);
        }
        assert!(matches!(
            exact_avg(10, 2, 8, 6, "avg"),
            Err(ViewError::Column { .. })
        ));
        Ok(())
    }

    #[test]
    fn avg_reduction_checks_accumulation_types_and_empty_groups() -> Result<(), ViewError> {
        let mut empty = Reduction::new(AggFn::Avg, &avg_column(AVG_MIN_SCALE))?;
        assert_eq!(empty.result("avg")?, Cell::Null);
        assert!(empty.observe(None, "avg").is_err());
        assert!(empty.observe(Some(&Cell::Null), "avg").is_err());

        let mut int_avg = Reduction::new(AggFn::Avg, &avg_column(AVG_MIN_SCALE))?;
        for value in [4_i64, 5, 5] {
            int_avg.observe(Some(&Cell::Int(value)), "avg")?;
        }
        assert_eq!(format_cell(&int_avg.result("avg")?)?, "4.666667");

        let mut dec_avg = Reduction::new(AggFn::Avg, &avg_column(AVG_MIN_SCALE))?;
        dec_avg.observe(Some(&Cell::Dec(125, 2)), "avg")?;
        dec_avg.observe(Some(&Cell::Dec(126, 2)), "avg")?;
        assert_eq!(format_cell(&dec_avg.result("avg")?)?, "1.255000");

        let mut mixed = Reduction::new(AggFn::Avg, &avg_column(AVG_MIN_SCALE))?;
        mixed.observe(Some(&Cell::Dec(10, 2)), "avg")?;
        assert!(matches!(
            mixed.observe(Some(&Cell::Dec(10, 4)), "avg"),
            Err(ViewError::Column { .. })
        ));

        let mut non_numeric = Reduction::new(AggFn::Avg, &avg_column(AVG_MIN_SCALE))?;
        assert!(matches!(
            non_numeric.observe(Some(&Cell::Text("bad".into())), "avg"),
            Err(ViewError::Column { .. })
        ));

        let mut overflow = Reduction::new(AggFn::Avg, &avg_column(AVG_MIN_SCALE))?;
        overflow.observe(Some(&Cell::Dec(i128::MAX, 6)), "avg")?;
        assert!(matches!(
            overflow.observe(Some(&Cell::Dec(1, 6)), "avg"),
            Err(ViewError::Column { .. })
        ));

        assert!(matches!(
            avg_target_scale(&CoreType::Int(IntRange { lo: 0, hi: 10 }), "avg"),
            Err(ViewError::Column { .. })
        ));
        assert!(matches!(
            avg_target_scale(&CoreType::Decimal(Box::new(widest_decimal(2))), "avg"),
            Err(ViewError::Column { .. })
        ));
        Ok(())
    }
}
