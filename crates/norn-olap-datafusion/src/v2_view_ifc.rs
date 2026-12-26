use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use datafusion::arrow::record_batch::RecordBatch;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Block, CoreProgram, Footprint, Op, RulePayloadV3};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::integrity::integrity_join;
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport};
use norn_ir::v2::view::{ViewIrV2, ViewValue};

use crate::snapshot_bus::{
    ArrowSnapshotBus, GovernedSlice, LABEL_METADATA_KEY, ROWS_LABEL_METADATA_KEY,
    label_flows_to_in_catalog, label_join,
};

use super::{Program, ViewError, cached_program};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClosedParts {
    pub rows: bool,
    pub columns: BTreeSet<String>,
}

pub(super) fn resolve_declassified_slice(
    bus: &ArrowSnapshotBus,
    (scope_key, table, view, footprint): (&str, &str, &ViewIrV2, &Footprint),
    (raw_slice, clearance, declassify_rules): (
        &GovernedSlice,
        &LabelSet,
        &BTreeMap<String, LabelSet>,
    ),
    (filter, computed): (Option<&Program>, &BTreeMap<usize, Arc<Program>>),
) -> Result<(u64, LabelSet, RecordBatch), ViewError> {
    let first_withheld = raw_slice
        .withheld_columns
        .first()
        .ok_or(ViewError::NoColumns)?
        .property
        .clone();
    if declassify_rules.is_empty() {
        return Err(ViewError::Withheld(first_withheld));
    }
    let combined = declassify_rules
        .values()
        .fold(clearance.clone(), |acc, label| label_join(&acc, label));
    let declass = bus.read_scoped(scope_key, &combined, footprint)?;
    if let Some(path) = declass.withheld_columns.first() {
        return Err(ViewError::Withheld(path.property.clone()));
    }
    let raw_batch = raw_slice.table(table).ok_or(ViewError::NoColumns)?;
    let batch = declass.table(table).ok_or(ViewError::NoColumns)?;
    let rows_label: LabelSet = batch
        .schema_ref()
        .metadata()
        .get(ROWS_LABEL_METADATA_KEY)
        .and_then(|json| serde_json::from_str(json).ok())
        .ok_or_else(|| ViewError::Withheld(first_withheld.clone()))?;
    if declass.version != raw_slice.version
        || batch.num_rows() != raw_batch.num_rows()
        || !bus.flows_to(&rows_label, clearance)
    {
        return Err(ViewError::Withheld(first_withheld));
    }
    let mut col_labels = BTreeMap::new();
    for field in batch.schema_ref().fields() {
        let label: LabelSet = field
            .metadata()
            .get(LABEL_METADATA_KEY)
            .and_then(|json| serde_json::from_str(json).ok())
            .ok_or_else(|| ViewError::Withheld(PropertyId(field.name().clone())))?;
        col_labels.insert(PropertyId(field.name().clone()), label);
    }
    let mut out_label = rows_label;
    for (_, path) in view.paths() {
        let label = col_labels
            .get(&path.property)
            .ok_or_else(|| ViewError::Withheld(path.property.clone()))?;
        if !bus.flows_to(label, clearance) {
            return Err(ViewError::Withheld(path.property));
        }
        out_label = label_join(&out_label, label);
    }
    for program in filter.into_iter().chain(computed.values().map(Arc::as_ref)) {
        let prog_label = check_program_ifc(
            program,
            &col_labels,
            clearance,
            bus.catalog(),
            declassify_rules,
            &first_withheld,
        )?;
        out_label = label_join(&out_label, &prog_label);
    }
    Ok((declass.version, out_label, batch.clone()))
}

#[derive(Clone, Default, PartialEq, Eq)]
struct DualLabel {
    obs: LabelSet,
    raw: LabelSet,
}

impl DualLabel {
    fn from_same(label: LabelSet) -> Self {
        Self {
            raw: label.clone(),
            obs: label,
        }
    }

    fn join(&self, other: &Self) -> Self {
        Self {
            obs: label_join(&self.obs, &other.obs),
            raw: label_join(&self.raw, &other.raw),
        }
    }
}

struct ProgramIfc<'a> {
    program: &'a CoreProgram,
    col_labels: &'a BTreeMap<PropertyId, LabelSet>,
    clearance: &'a LabelSet,
    catalog: Option<&'a LabelCatalog>,
    declassify_rules: &'a BTreeMap<String, LabelSet>,
    fallback: &'a PropertyId,
    traps: BTreeSet<ValueId>,
    matches: &'a BTreeMap<TableId, MatchReport>,
    over_budget: bool,
    values: BTreeMap<ValueId, DualLabel>,
    side_channel: LabelSet,
}

impl ProgramIfc<'_> {
    fn label_of(&self, id: ValueId) -> Result<DualLabel, ViewError> {
        self.values
            .get(&id)
            .cloned()
            .ok_or_else(|| ViewError::Withheld(self.fallback.clone()))
    }

    fn join2(&self, lhs: ValueId, rhs: ValueId) -> Result<DualLabel, ViewError> {
        Ok(self.label_of(lhs)?.join(&self.label_of(rhs)?))
    }

    fn eval_block(&mut self, block: &Block, pc: &DualLabel) -> Result<DualLabel, ViewError> {
        for binding in &block.lets {
            let label = self.eval_op(&binding.op, pc)?.join(pc);
            if BTreeSet::contains(&self.traps, &binding.id) || self.over_budget {
                self.side_channel = label_join(&self.side_channel, &label.raw);
            }
            self.values.insert(binding.id, label);
        }
        self.label_of(block.result)
    }

    fn eval_op(&mut self, op: &Op, pc: &DualLabel) -> Result<DualLabel, ViewError> {
        match op {
            Op::Const { .. } | Op::Param { .. } => Ok(DualLabel::default()),
            Op::ReadSetting { as_of, .. } => {
                as_of.map_or_else(|| Ok(DualLabel::default()), |id| self.label_of(id))
            }
            Op::Un { arg: value, .. }
            | Op::Unwrap { value }
            | Op::Endorse { value, .. }
            | Op::Field { record: value, .. }
            | Op::Take { text: value, .. }
            | Op::Tokens { text: value, .. } => self.label_of(*value),
            Op::Record { fields } => fields.values().try_fold(DualLabel::default(), |label, id| {
                Ok(label.join(&self.label_of(*id)?))
            }),
            Op::List { items } => items.iter().try_fold(DualLabel::default(), |label, id| {
                Ok(label.join(&self.label_of(*id)?))
            }),
            Op::Read { path } | Op::Exists { path } => self
                .col_labels
                .get(&path.property)
                .cloned()
                .map(DualLabel::from_same)
                .ok_or_else(|| ViewError::Withheld(path.property.clone())),
            Op::Bin { lhs, rhs, .. }
            | Op::Div {
                num: lhs, den: rhs, ..
            }
            | Op::DateAddMonths {
                date: lhs,
                months: rhs,
                ..
            }
            | Op::StartsWith {
                text: lhs,
                prefix: rhs,
            }
            | Op::DaysBetween { from: lhs, to: rhs }
            | Op::SecondsBetween { from: lhs, to: rhs }
            | Op::AddDays {
                date: lhs,
                days: rhs,
            }
            | Op::AddSeconds {
                instant: lhs,
                seconds: rhs,
            }
            | Op::ListConcat { lhs, rhs }
            | Op::ScaledBinary { lhs, rhs, .. } => self.join2(*lhs, *rhs),
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => Ok(self
                .join2(*a_start, *a_end)?
                .join(&self.join2(*b_start, *b_end)?)),
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => Ok(self.join2(*local, *zone)?.join(&self.label_of(*policy)?)),
            Op::ListQuery { list, query } => match query.operand() {
                Some(operand) => self.join2(*list, operand),
                None => self.label_of(*list),
            },
            Op::AgreeBy {
                list, elem, step, ..
            } => {
                let step_pc = pc.join(&self.label_of(*list)?);
                self.values.insert(*elem, step_pc.clone());
                Ok(step_pc.join(&self.eval_block(step, &step_pc)?))
            }
            Op::Tally {
                list,
                filter,
                measure,
            } => self.eval_tally(*list, filter.as_ref(), measure),
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let branch_pc = pc.join(&self.label_of(*cond)?);
                let then_label = self.eval_block(then, &branch_pc)?;
                let else_label = self.eval_block(otherwise, &branch_pc)?;
                Ok(branch_pc.join(&then_label.join(&else_label)))
            }
            Op::Match { table, scrutinees } => self.eval_match(*table, scrutinees, pc),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.eval_fold([*list, *init, *acc, *elem], step, pc),
            Op::Declassify { value, rule } => self.eval_declassify(*value, rule),
        }
    }

    fn eval_tally(
        &self,
        list: ValueId,
        filter: Option<&norn_ir::v2::core::TallyFilter>,
        measure: &norn_ir::v2::core::TallyMeasure,
    ) -> Result<DualLabel, ViewError> {
        let mut label = self.label_of(list)?;
        if let Some(filter) = filter {
            label = label.join(&self.label_of(filter.rhs)?);
        }
        if let norn_ir::v2::core::TallyMeasure::SumCompare { rhs, .. } = measure {
            label = label.join(&self.label_of(*rhs)?);
        }
        Ok(label)
    }

    fn eval_declassify(&self, value: ValueId, rule: &str) -> Result<DualLabel, ViewError> {
        let source = self.label_of(value)?;
        if let Some(rule_label) = self.declassify_rules.get(rule)
            && (!source.obs.local_only || self.clearance.local_only)
            && label_flows_to_in_catalog(
                self.catalog,
                &source.obs,
                &label_join(rule_label, self.clearance),
            )
        {
            let mut lowered = if label_flows_to_in_catalog(self.catalog, &source.obs, rule_label) {
                LabelSet::default()
            } else {
                self.clearance.clone()
            };
            lowered.local_only = source.obs.local_only || lowered.local_only;
            lowered.integrity = integrity_join(source.obs.integrity, lowered.integrity);
            Ok(DualLabel {
                obs: lowered,
                raw: source.raw,
            })
        } else {
            Ok(source)
        }
    }

    fn eval_match(
        &mut self,
        table: TableId,
        scrutinees: &[ValueId],
        pc: &DualLabel,
    ) -> Result<DualLabel, ViewError> {
        let mut running = pc.clone();
        for id in scrutinees {
            running = running.join(&self.label_of(*id)?);
        }
        let program = self.program;
        let Some(spec) = program.tables.get(table) else {
            return Err(ViewError::Withheld(PropertyId("match".to_owned())));
        };
        let mut result = running.clone();
        for arm in spec.arms.iter() {
            if let Some(guard) = &arm.guard {
                let guard_label = self.eval_block(guard, &running)?;
                running = running.join(&guard_label);
            }
            let arm_label = self.eval_block(&arm.body, &running)?;
            result = result.join(&running.join(&arm_label));
        }
        let may_miss = self.matches.get(&table).is_none_or(|report| {
            !matches!(report.exhaustiveness, Exhaustiveness::Exhaustive)
                || (spec.hit_policy == HitPolicyV3::Unique && !report.overlaps.is_empty())
        });
        if may_miss && spec.hit_policy != HitPolicyV3::Collect {
            self.side_channel = label_join(&self.side_channel, &running.raw);
        }
        Ok(result)
    }

    fn eval_fold(
        &mut self,
        ids: [ValueId; 4],
        step: &Block,
        pc: &DualLabel,
    ) -> Result<DualLabel, ViewError> {
        let [list, init, acc, elem] = ids;
        let list_label = self.label_of(list)?;
        let step_pc = pc.join(&list_label);
        let mut acc_label = self.label_of(init)?;
        loop {
            self.values.insert(elem, list_label.join(&step_pc));
            self.values.insert(acc, acc_label.clone());
            let stepped = self.eval_block(step, &step_pc)?;
            let next = acc_label.join(&stepped);
            if next == acc_label {
                break;
            }
            acc_label = next;
        }
        Ok(step_pc.join(&acc_label))
    }
}

pub fn closed_parts(
    view: &ViewIrV2,
    labels: &BTreeMap<PropertyId, LabelSet>,
    clearance: &LabelSet,
    catalog: &LabelCatalog,
    declassify_rules: &BTreeMap<String, LabelSet>,
) -> Result<ClosedParts, ViewError> {
    let stored = |property: &PropertyId| {
        labels
            .get(property)
            .is_none_or(|label| !label_flows_to_in_catalog(Some(catalog), label, clearance))
    };
    let computed = |rule: &RulePayloadV3| {
        let program = cached_program(rule)?;
        let fallback = PropertyId(view.view_id.clone());
        match check_program_ifc(
            &program,
            labels,
            clearance,
            Some(catalog),
            declassify_rules,
            &fallback,
        ) {
            Ok(_) => Ok(false),
            Err(ViewError::Withheld(_)) => Ok(true),
            Err(error) => Err(error),
        }
    };
    if let Some((_, path)) = view
        .paths()
        .into_iter()
        .find(|(_, path)| !path.hops.is_empty())
    {
        return Err(ViewError::HopUnsupported(path));
    }
    let mut closed = ClosedParts {
        rows: view.group_by.iter().any(stored),
        columns: BTreeSet::new(),
    };
    if let Some(filter) = &view.filter {
        closed.rows |= computed(filter)?;
    }
    for column in &view.select {
        let hidden = match &column.value {
            ViewValue::Field { path }
            | ViewValue::Aggregate {
                path: Some(path), ..
            } => stored(&path.property),
            ViewValue::Aggregate { path: None, .. } => false,
            ViewValue::Computed { rule } => computed(rule)?,
        };
        if hidden {
            closed.columns.insert(column.name.clone());
        }
    }
    closed.rows |= view
        .order_by
        .iter()
        .any(|order| closed.columns.contains(&order.column))
        || view
            .select
            .iter()
            .all(|column| closed.columns.contains(&column.name));
    let mut open = view.select.iter();
    closed.rows |= super::grouped(view)
        && view.group_by.is_empty()
        && !open.any(|column| {
            matches!(column.value, ViewValue::Aggregate { .. })
                && !closed.columns.contains(&column.name)
        });
    Ok(closed)
}

fn check_program_ifc(
    program: &Program,
    col_labels: &BTreeMap<PropertyId, LabelSet>,
    clearance: &LabelSet,
    catalog: Option<&LabelCatalog>,
    declassify_rules: &BTreeMap<String, LabelSet>,
    fallback: &PropertyId,
) -> Result<LabelSet, ViewError> {
    let report = program.core.report();
    let core_program = program.core.program();
    let mut ifc = ProgramIfc {
        program: core_program,
        col_labels,
        clearance,
        catalog,
        declassify_rules,
        fallback,
        traps: report.traps.iter().map(|site| site.at).collect(),
        matches: program.core.match_reports(),
        over_budget: report.cost_bound > program.core.budget(),
        values: BTreeMap::new(),
        side_channel: LabelSet::default(),
    };
    let body_label = ifc.eval_block(&core_program.body, &DualLabel::default())?;
    let final_label = label_join(&body_label.obs, &ifc.side_channel);
    if !label_flows_to_in_catalog(catalog, &final_label, clearance) {
        let withheld = program
            .paths
            .iter()
            .find(|path| {
                col_labels
                    .get(&path.property)
                    .is_none_or(|label| !label_flows_to_in_catalog(catalog, label, clearance))
            })
            .map_or_else(|| fallback.clone(), |path| path.property.clone());
        return Err(ViewError::Withheld(withheld));
    }
    Ok(final_label)
}
