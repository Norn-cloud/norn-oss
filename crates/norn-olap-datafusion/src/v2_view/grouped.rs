use std::collections::BTreeMap;

use norn_ir::v2::label::LabelSet;
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewValue};

use super::{Cell, Prepared, Row, ViewError, ViewRows, finish, mismatch, output, validate_limit};
use crate::snapshot_bus::{ArrowSnapshotBus, SnapshotTable, label_join};

enum Reduction {
    Count(i64),
    Sum { total: i128, scale: Option<u8> },
    Min(Cell),
    Max(Cell),
}

impl Reduction {
    const fn new(fun: AggFn) -> Self {
        match fun {
            AggFn::Count => Self::Count(0),
            AggFn::Sum => Self::Sum {
                total: 0,
                scale: None,
            },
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
                if *current == Cell::Null || value < current {
                    current.clone_from(value);
                }
            }
            (Self::Max(current), Some(value)) => {
                if *current == Cell::Null || value > current {
                    current.clone_from(value);
                }
            }
            (Self::Sum { total, scale }, Some(value)) => {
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
                if scale.is_some() && *scale != cell_scale {
                    return Err(mismatch(name, "a sum over mixed scales"));
                }
                *scale = cell_scale;
                *total = total.checked_add(mantissa).ok_or_else(overflow)?;
            }
        }
        Ok(())
    }

    fn result(&self, name: &str) -> Result<Cell, ViewError> {
        match self {
            Self::Count(rows) => Ok(Cell::Int(*rows)),
            Self::Sum {
                total,
                scale: Some(scale),
            } => Ok(Cell::Dec(*total, *scale)),
            Self::Sum { total, scale: None } => i64::try_from(*total)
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

pub fn query_grouped_pages<E>(
    view: &ViewIrV2,
    clearance: &LabelSet,
    declassify: &BTreeMap<String, LabelSet>,
    limits: (Option<u32>, usize),
    pages: impl IntoIterator<Item = Result<(u64, SnapshotTable), E>>,
    refuse: impl Fn(ViewError) -> E,
) -> Result<ViewRows, E> {
    let (limit, group_limit) = limits;
    let limit = validate_limit(view, limit).map_err(&refuse)?;
    if !view
        .select
        .iter()
        .any(|column| matches!(column.value, ViewValue::Aggregate { .. }))
    {
        return Err(refuse(ViewError::Contract(
            "expected an aggregate view".into(),
        )));
    }
    let prepared = Prepared::new(view).map_err(&refuse)?;
    let mut groups = Groups::new(view, group_limit).map_err(&refuse)?;
    let mut version = None;
    let mut label = LabelSet::default();
    for page in pages {
        let (current, table) = page?;
        if *version.get_or_insert(current) != current {
            return Err(refuse(ViewError::Contract(
                "aggregate snapshot changed".into(),
            )));
        }
        let bus = ArrowSnapshotBus::new(0);
        bus.publish(1, &[table])
            .map_err(|error| refuse(error.into()))?;
        let (_, selected, rows) = prepared
            .rows(&bus, bus.scope_key(), clearance, declassify)
            .map_err(&refuse)?;
        label = label_join(&label, &selected);
        groups.extend(view, rows).map_err(&refuse)?;
    }
    let version =
        version.ok_or_else(|| refuse(ViewError::Contract("missing source snapshot".into())))?;
    let rows = groups.project(&prepared).map_err(&refuse)?;
    finish(view, rows, limit, version, label).map_err(refuse)
}
