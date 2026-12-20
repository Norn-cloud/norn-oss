use std::collections::BTreeMap;

use norn_ir::v2::label::LabelSet;
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewValue};

use super::{Cell, Prepared, Row, ViewError, ViewRows, finish, mismatch, output, validate_limit};
use crate::snapshot_bus::{ArrowSnapshotBus, label_join};

enum Reduction {
    Count(i64),
    Sum(Option<(i128, Option<u8>)>),
    Min(Cell),
    Max(Cell),
}

impl Reduction {
    const fn new(fun: AggFn) -> Self {
        match fun {
            AggFn::Count => Self::Count(0),
            AggFn::Sum => Self::Sum(None),
            AggFn::Min => Self::Min(Cell::Null),
            AggFn::Max => Self::Max(Cell::Null),
        }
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
            Self::Min(value) | Self::Max(value) => Ok(value.clone()),
        }
    }
}

pub(super) struct Group {
    first: Option<Row>,
    reductions: BTreeMap<usize, Reduction>,
}

impl Group {
    fn new(view: &ViewIrV2) -> Self {
        let reductions = view
            .select
            .iter()
            .enumerate()
            .filter_map(|(index, column)| {
                if let ViewValue::Aggregate { fun, .. } = &column.value {
                    Some((index, Reduction::new(*fun)))
                } else {
                    None
                }
            })
            .collect();
        Self {
            first: None,
            reductions,
        }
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
            groups.insert(Vec::new(), Group::new(view));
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
            self.groups
                .entry(key)
                .or_insert_with(|| Group::new(view))
                .push(view, row)?;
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
