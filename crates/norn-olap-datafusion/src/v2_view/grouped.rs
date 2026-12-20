use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use norn_core::{Dec, MAX_SCALE};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, ViewColumn, ViewIrV2, ViewValue};

use super::{
    Cell, Prepared, Row, ViewError, ViewRows, decimal_of, finish, mismatch, output, unwrap_option,
    validate_limit,
};
use crate::snapshot_bus::{ArrowSnapshotBus, label_join};

const AVG_MIN_SCALE: u8 = 6;

pub(super) fn avg_target_scale(ty: &CoreType, name: &str) -> Result<u8, ViewError> {
    let (inner, _) = unwrap_option(ty);
    let Some(decimal) = decimal_of(inner) else {
        return Err(mismatch(name, "an average requires a decimal column"));
    };
    if decimal.scale < AVG_MIN_SCALE || decimal.scale > MAX_SCALE {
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
    let extra_scale = target_scale
        .checked_sub(source_scale)
        .ok_or_else(|| mismatch(name, "an average scale narrower than its input"))?;
    let den = u128::from(count);
    let mag = sum.unsigned_abs();
    let mut quot = mag.checked_div(den).ok_or_else(overflow)?;
    let mut rem = mag.checked_rem(den).ok_or_else(overflow)?;
    for _ in 0..extra_scale {
        let scaled = rem.checked_mul(10).ok_or_else(overflow)?;
        let digit = scaled.checked_div(den).ok_or_else(overflow)?;
        rem = scaled.checked_rem(den).ok_or_else(overflow)?;
        quot = quot
            .checked_mul(10)
            .and_then(|shifted| shifted.checked_add(digit))
            .ok_or_else(overflow)?;
    }
    let rest = den.checked_sub(rem).ok_or_else(overflow)?;
    let round_up = match rem.cmp(&rest) {
        Ordering::Less => false,
        Ordering::Greater => true,
        Ordering::Equal => (quot & 1) != 0,
    };
    let rounded = if round_up {
        quot.checked_add(1).ok_or_else(overflow)?
    } else {
        quot
    };
    let signed = i128::try_from(rounded).map_err(|_big| overflow())?;
    let mantissa = if sum < 0 {
        signed.checked_neg().ok_or_else(overflow)?
    } else {
        signed
    };
    let dec = Dec::new(mantissa, target_scale).ok_or_else(overflow)?;
    Ok(Cell::Dec(dec.mantissa(), dec.scale()))
}

struct AvgState {
    sum: i128,
    count: u64,
    source_scale: Option<u8>,
    target_scale: u8,
}

enum Reduction {
    Count(i64),
    Sum(Option<(i128, Option<u8>)>),
    Avg(AvgState),
    Min(Cell),
    Max(Cell),
}

impl Reduction {
    fn new(fun: AggFn, column: &ViewColumn) -> Result<Self, ViewError> {
        Ok(match fun {
            AggFn::Count => Self::Count(0),
            AggFn::Sum => Self::Sum(None),
            AggFn::Avg => Self::Avg(AvgState {
                sum: 0,
                count: 0,
                source_scale: None,
                target_scale: avg_target_scale(&column.ty, &column.name)?,
            }),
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
            (Self::Sum(accumulator), Some(value)) => {
                let (mantissa, cell_scale) = match value {
                    Cell::Int(number) => (i128::from(*number), None),
                    Cell::Dec(mantissa, cell_scale) => (*mantissa, Some(*cell_scale)),
                    Cell::Null
                    | Cell::Bool(_)
                    | Cell::Text(_)
                    | Cell::Date(_)
                    | Cell::Instant(_) => {
                        return Err(mismatch(name, "a sum over a non-numeric column"));
                    }
                };
                let (total, scale) = accumulator.get_or_insert((0, cell_scale));
                if *scale != cell_scale {
                    return Err(mismatch(name, "a sum over mixed scales"));
                }
                *total = total.checked_add(mantissa).ok_or_else(overflow)?;
            }
            (Self::Avg(avg), Some(value)) => {
                let (mantissa, cell_scale) = match value {
                    Cell::Int(number) => (i128::from(*number), None),
                    Cell::Dec(mantissa, cell_scale) => (*mantissa, Some(*cell_scale)),
                    Cell::Null
                    | Cell::Bool(_)
                    | Cell::Text(_)
                    | Cell::Date(_)
                    | Cell::Instant(_) => {
                        return Err(mismatch(name, "an average over a non-numeric column"));
                    }
                };
                if avg.count == 0 {
                    avg.source_scale = cell_scale;
                } else if avg.source_scale != cell_scale {
                    return Err(mismatch(name, "an average over mixed scales"));
                }
                avg.sum = avg.sum.checked_add(mantissa).ok_or_else(overflow)?;
                avg.count = avg.count.checked_add(1).ok_or_else(overflow)?;
            }
        }
        Ok(())
    }

    fn result(&self, name: &str) -> Result<Cell, ViewError> {
        match self {
            Self::Count(rows) => Ok(Cell::Int(*rows)),
            Self::Sum(None) => Ok(Cell::Int(0)),
            Self::Sum(Some((total, Some(scale)))) => Ok(Cell::Dec(*total, *scale)),
            Self::Sum(Some((total, None))) => i64::try_from(*total)
                .map(Cell::Int)
                .map_err(|_big| mismatch(name, "an exact sum past the representable range")),
            Self::Avg(avg) => {
                if avg.count == 0 {
                    Ok(Cell::Null)
                } else {
                    exact_avg(
                        avg.sum,
                        avg.count,
                        avg.source_scale.unwrap_or(0),
                        avg.target_scale,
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
            let key = view
                .group_by
                .iter()
                .map(|property| row.get(property).cloned().unwrap_or(Cell::Null))
                .collect::<Vec<_>>();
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
        self.groups
            .into_values()
            .map(|group| {
                let first = group.first.as_ref().unwrap_or(&empty);
                output(plan.view, &plan.computed, first, Some(&group))
            })
            .collect()
    }
}

pub struct GroupedView<'a> {
    plan: Prepared<'a>,
    groups: Groups,
    clearance: LabelSet,
    declassify: BTreeMap<String, LabelSet>,
    limit: u32,
    snapshot: Option<(String, u64, LabelSet)>,
}

impl<'a> GroupedView<'a> {
    pub fn new(
        view: &'a ViewIrV2,
        clearance: LabelSet,
        declassify: BTreeMap<String, LabelSet>,
        limit: Option<u32>,
        group_limit: usize,
    ) -> Result<Self, ViewError> {
        let limit = validate_limit(view, limit)?;
        if !view
            .select
            .iter()
            .any(|column| matches!(column.value, ViewValue::Aggregate { .. }))
        {
            return Err(ViewError::Contract("expected an aggregate view".into()));
        }
        Ok(Self {
            plan: Prepared::new(view)?,
            groups: Groups::new(view, group_limit)?,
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
            return Err(ViewError::Contract("aggregate scope changed".into()));
        }
        let (version, label, rows) =
            self.plan
                .rows(bus, scope, &self.clearance, &self.declassify)?;
        if let Some((_, pinned, prior)) = &mut self.snapshot {
            if *pinned != version {
                return Err(ViewError::Contract("aggregate snapshot changed".into()));
            }
            *prior = label_join(prior, &label);
        } else {
            self.snapshot = Some((scope.to_owned(), version, label));
        }
        self.groups.extend(self.plan.view, rows)?;
        Ok(self)
    }

    pub fn finish(self) -> Result<ViewRows, ViewError> {
        let (_, version, label) = self
            .snapshot
            .ok_or_else(|| ViewError::Contract("missing source snapshot".into()))?;
        let rows = self.groups.project(&self.plan)?;
        finish(self.plan.view, rows, self.limit, version, label)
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
            ty: CoreType::Option {
                inner: Box::new(CoreType::Decimal(Box::new(widest_decimal(scale)))),
            },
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
        empty.observe(None, "avg")?;
        empty.observe(Some(&Cell::Null), "avg")?;
        assert_eq!(empty.result("avg")?, Cell::Null);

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
