//! Sound information-flow checking for `Op::Declassify` in Tier-2 views.
//!
//! A marked input column above raw `clearance` may be read strictly when every
//! reference to it across the view's projections, aggregates, group-bys,
//! filter, control flow, and trap sites flows through an authorized
//! `Op::Declassify` whose rule covers the column's markings.

use std::collections::{BTreeMap, BTreeSet};

use datafusion::arrow::record_batch::RecordBatch;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Block, CoreProgram, Footprint, Op};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport};
use norn_ir::v2::view::ViewIrV2;

use crate::snapshot_bus::{
    ArrowSnapshotBus, GovernedSlice, LABEL_METADATA_KEY, ROWS_LABEL_METADATA_KEY, label_flows_to,
    label_join,
};

use super::{Program, ViewError};

/// Admit a slice whose columns exceed raw `clearance` strictly when every
/// reference to those columns flows through an authorized `Op::Declassify`.
pub(super) fn resolve_declassified_slice(
    bus: &ArrowSnapshotBus,
    (scope_key, table, view, footprint): (&str, &str, &ViewIrV2, &Footprint),
    (raw_slice, clearance, declassify_rules): (
        &GovernedSlice,
        &LabelSet,
        &BTreeMap<String, LabelSet>,
    ),
    (filter, computed): (Option<&Program>, &BTreeMap<usize, Program>),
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
    if batch.num_rows() != raw_batch.num_rows() || !label_flows_to(&rows_label, clearance) {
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
        if !label_flows_to(label, clearance) {
            return Err(ViewError::Withheld(path.property));
        }
        out_label = label_join(&out_label, label);
    }
    for program in filter.into_iter().chain(computed.values()) {
        let prog_label = check_program_ifc(
            program,
            &col_labels,
            clearance,
            declassify_rules,
            &first_withheld,
        )?;
        out_label = label_join(&out_label, &prog_label);
    }
    Ok((declass.version, out_label, batch.clone()))
}

struct ProgramIfc<'a> {
    program: &'a CoreProgram,
    col_labels: &'a BTreeMap<PropertyId, LabelSet>,
    clearance: &'a LabelSet,
    declassify_rules: &'a BTreeMap<String, LabelSet>,
    traps: BTreeSet<ValueId>,
    matches: &'a BTreeMap<TableId, MatchReport>,
    over_budget: bool,
    values: BTreeMap<ValueId, LabelSet>,
    side_channel: LabelSet,
}

impl ProgramIfc<'_> {
    fn label_of(&self, id: ValueId) -> LabelSet {
        self.values.get(&id).cloned().unwrap_or_default()
    }

    fn join2(&self, lhs: ValueId, rhs: ValueId) -> LabelSet {
        label_join(&self.label_of(lhs), &self.label_of(rhs))
    }

    fn eval_block(&mut self, block: &Block, pc: &LabelSet) -> Result<LabelSet, ViewError> {
        for binding in &block.lets {
            let label = label_join(&self.eval_op(&binding.op, pc)?, pc);
            if BTreeSet::contains(&self.traps, &binding.id) || self.over_budget {
                self.side_channel = label_join(&self.side_channel, &label);
            }
            self.values.insert(binding.id, label);
        }
        Ok(self.label_of(block.result))
    }

    fn eval_op(&mut self, op: &Op, pc: &LabelSet) -> Result<LabelSet, ViewError> {
        match op {
            Op::Const { .. } | Op::Param { .. } => Ok(LabelSet::default()),
            Op::ReadSetting { as_of, .. } => {
                Ok(as_of.map_or_else(LabelSet::default, |id| self.label_of(id)))
            }
            Op::Un { arg, .. } => Ok(self.label_of(*arg)),
            Op::Unwrap { value } => Ok(self.label_of(*value)),
            Op::Field { record, .. } => Ok(self.label_of(*record)),
            Op::Read { path } | Op::Exists { path } => self
                .col_labels
                .get(&path.property)
                .cloned()
                .ok_or_else(|| ViewError::Withheld(path.property.clone())),
            Op::Bin { lhs, rhs, .. } => Ok(self.join2(*lhs, *rhs)),
            Op::Div { num, den, .. } => Ok(self.join2(*num, *den)),
            Op::DateAddMonths { date, months, .. } => Ok(self.join2(*date, *months)),
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let branch_pc = label_join(pc, &self.label_of(*cond));
                let then_label = self.eval_block(then, &branch_pc)?;
                let else_label = self.eval_block(otherwise, &branch_pc)?;
                Ok(label_join(
                    &branch_pc,
                    &label_join(&then_label, &else_label),
                ))
            }
            Op::Match { table, scrutinees } => self.eval_match(*table, scrutinees, pc),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.eval_fold([*list, *init, *acc, *elem], step, pc),
            Op::Declassify { value, rule } => {
                let source = self.label_of(*value);
                if let Some(rule_label) = self.declassify_rules.get(rule)
                    && (!source.local_only || self.clearance.local_only)
                    && label_flows_to(&source, &label_join(rule_label, self.clearance))
                {
                    let lowered = if label_flows_to(&source, rule_label) {
                        LabelSet::default()
                    } else {
                        self.clearance.clone()
                    };
                    Ok(lowered)
                } else {
                    Ok(source)
                }
            }
        }
    }

    fn eval_match(
        &mut self,
        table: TableId,
        scrutinees: &[ValueId],
        pc: &LabelSet,
    ) -> Result<LabelSet, ViewError> {
        let mut running = scrutinees
            .iter()
            .fold(pc.clone(), |acc, id| label_join(&acc, &self.label_of(*id)));
        let program = self.program;
        let Some(spec) = program.tables.get(table) else {
            return Err(ViewError::Withheld(PropertyId("match".to_owned())));
        };
        let mut result = running.clone();
        for arm in spec.arms.iter() {
            if let Some(guard) = &arm.guard {
                let guard_label = self.eval_block(guard, &running)?;
                running = label_join(&running, &guard_label);
            }
            let arm_label = self.eval_block(&arm.body, &running)?;
            result = label_join(&result, &label_join(&running, &arm_label));
        }
        let may_miss = self.matches.get(&table).is_none_or(|report| {
            !matches!(report.exhaustiveness, Exhaustiveness::Exhaustive)
                || (spec.hit_policy == HitPolicyV3::Unique && !report.overlaps.is_empty())
        });
        if may_miss && spec.hit_policy != HitPolicyV3::Collect {
            self.side_channel = label_join(&self.side_channel, &running);
        }
        Ok(result)
    }

    fn eval_fold(
        &mut self,
        ids: [ValueId; 4],
        step: &Block,
        pc: &LabelSet,
    ) -> Result<LabelSet, ViewError> {
        let [list, init, acc, elem] = ids;
        let list_label = self.label_of(list);
        let step_pc = label_join(pc, &list_label);
        let mut acc_label = self.label_of(init);
        loop {
            self.values.insert(elem, label_join(&list_label, &step_pc));
            self.values.insert(acc, acc_label.clone());
            let stepped = self.eval_block(step, &step_pc)?;
            let next = label_join(&acc_label, &stepped);
            if next == acc_label {
                break;
            }
            acc_label = next;
        }
        Ok(label_join(&step_pc, &acc_label))
    }
}

fn check_program_ifc(
    program: &Program,
    col_labels: &BTreeMap<PropertyId, LabelSet>,
    clearance: &LabelSet,
    declassify_rules: &BTreeMap<String, LabelSet>,
    fallback: &PropertyId,
) -> Result<LabelSet, ViewError> {
    let report = program.core.report();
    let core_program = program.core.program();
    let mut ifc = ProgramIfc {
        program: core_program,
        col_labels,
        clearance,
        declassify_rules,
        traps: report.traps.iter().map(|site| site.at).collect(),
        matches: program.core.match_reports(),
        over_budget: report.cost_bound > program.core.budget(),
        values: BTreeMap::new(),
        side_channel: LabelSet::default(),
    };
    let body_label = ifc.eval_block(&core_program.body, &LabelSet::default())?;
    let final_label = label_join(&body_label, &ifc.side_channel);
    if !label_flows_to(&final_label, clearance) {
        let withheld = program
            .paths
            .iter()
            .find(|path| {
                col_labels
                    .get(&path.property)
                    .is_none_or(|label| !label_flows_to(label, clearance))
            })
            .map_or_else(|| fallback.clone(), |path| path.property.clone());
        return Err(ViewError::Withheld(withheld));
    }
    Ok(final_label)
}
