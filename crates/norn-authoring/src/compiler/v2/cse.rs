use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{Block, CoreProgram, Let, ListQuery, Op, TallyFilter, TallyMeasure};
use norn_ir::v2::idx::{Idx as _, IdxVec, TableId, ValueId};
use norn_ir::v2::matching::MatchTable;

pub(super) fn deduplicate(program: &mut CoreProgram) {
    let mut tables: Vec<MatchTable> = program.tables.iter().cloned().collect();
    let mut state = State {
        next_id: 0,
        remap: BTreeMap::new(),
        tables: &mut tables,
        visited_tables: BTreeSet::new(),
        deps: BTreeMap::new(),
        leaves: BTreeSet::new(),
        cond_links: BTreeMap::new(),
    };
    let mut body = program.body.clone();
    let seen = BTreeMap::new();
    if state.optimize_block(&mut body, &seen).is_none() {
        return;
    }
    let mut rebuilt_tables = IdxVec::new();
    for table in tables {
        if rebuilt_tables.push(table).is_err() {
            return;
        }
    }
    program.body = body;
    program.tables = rebuilt_tables;
}

struct State<'a> {
    next_id: u32,
    remap: BTreeMap<ValueId, ValueId>,
    tables: &'a mut [MatchTable],
    visited_tables: BTreeSet<TableId>,
    deps: BTreeMap<ValueId, BTreeSet<ValueId>>,
    leaves: BTreeSet<ValueId>,
    cond_links: BTreeMap<ValueId, Vec<ValueId>>,
}

impl State<'_> {
    fn alloc(&mut self) -> Option<ValueId> {
        let id = ValueId::from_raw(self.next_id);
        self.next_id = self.next_id.checked_add(1)?;
        Some(id)
    }

    fn resolve(&self, id: ValueId) -> ValueId {
        self.remap.get(&id).copied().unwrap_or(id)
    }

    fn record_binding(&mut self, id: ValueId, op: &Op) {
        let direct = direct_operands(op);
        if matches!(
            op,
            Op::Const { .. } | Op::Param { .. } | Op::Read { .. } | Op::Exists { .. }
        ) {
            self.leaves.insert(id);
        }
        if matches!(op, Op::Bin { .. } | Op::Un { .. }) {
            self.cond_links.insert(id, direct.clone());
        }
        let mut all = BTreeSet::from([id]);
        for operand in direct {
            if let Some(sub) = self.deps.get(&operand) {
                all.extend(sub.iter().copied());
            } else {
                all.insert(operand);
            }
        }
        self.deps.insert(id, all);
    }

    fn narrowed_roots(&self, cond: ValueId) -> BTreeSet<ValueId> {
        let mut roots = BTreeSet::new();
        let mut stack = vec![cond];
        while let Some(id) = stack.pop() {
            if !roots.insert(id) {
                continue;
            }
            if let Some(children) = self.cond_links.get(&id) {
                stack.extend(children.iter().copied());
            }
        }
        roots
    }

    fn branch_local(
        &self,
        local: &BTreeMap<Vec<u8>, ValueId>,
        cond: ValueId,
    ) -> BTreeMap<Vec<u8>, ValueId> {
        let narrowed = self.narrowed_roots(cond);
        local
            .iter()
            .filter(|(_, id)| {
                self.leaves.contains(id)
                    || narrowed.contains(id)
                    || self
                        .deps
                        .get(id)
                        .is_none_or(|deps| deps.is_disjoint(&narrowed))
            })
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    fn optimize_block(
        &mut self,
        block: &mut Block,
        outer: &BTreeMap<Vec<u8>, ValueId>,
    ) -> Option<BTreeMap<Vec<u8>, ValueId>> {
        let mut local = outer.clone();
        let original = std::mem::take(&mut block.lets);
        let mut kept = Vec::with_capacity(original.len());

        for binding in original {
            let old_id = binding.id;
            let ty = binding.ty;
            let (op, shareable) = self.rewrite_op(binding.op, &local)?;
            if shareable && let Ok(key) = norn_canonical::canonical_json_exact_of(&(&ty, &op)) {
                if let Some(&existing) = local.get(&key) {
                    self.remap.insert(old_id, existing);
                    continue;
                }
                let new_id = self.alloc()?;
                self.remap.insert(old_id, new_id);
                self.record_binding(new_id, &op);
                local.insert(key, new_id);
                kept.push(Let { id: new_id, ty, op });
            } else {
                let new_id = self.alloc()?;
                self.remap.insert(old_id, new_id);
                self.record_binding(new_id, &op);
                kept.push(Let { id: new_id, ty, op });
            }
        }

        block.lets = kept;
        block.result = self.resolve(block.result);
        Some(local)
    }

    fn rewrite_op(&mut self, op: Op, local: &BTreeMap<Vec<u8>, ValueId>) -> Option<(Op, bool)> {
        match op {
            Op::If { .. } | Op::Match { .. } | Op::Fold { .. } | Op::AgreeBy { .. } => {
                Some((self.rewrite_scoped_op(op, local)?, false))
            }
            Op::Declassify { value, rule } => Some((
                Op::Declassify {
                    value: self.resolve(value),
                    rule,
                },
                false,
            )),
            Op::Endorse { value, rule } => Some((
                Op::Endorse {
                    value: self.resolve(value),
                    rule,
                },
                false,
            )),
            other @ (Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::ListQuery { .. }
            | Op::Tally { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::ReadSetting { .. }) => Some((self.rewrite_leaf(other), true)),
        }
    }

    fn rewrite_scoped_op(&mut self, op: Op, local: &BTreeMap<Vec<u8>, ValueId>) -> Option<Op> {
        match op {
            Op::If {
                cond,
                mut then,
                mut otherwise,
            } => {
                let cond = self.resolve(cond);
                let branch = self.branch_local(local, cond);
                self.optimize_block(&mut then, &branch)?;
                self.optimize_block(&mut otherwise, &branch)?;
                Some(Op::If {
                    cond,
                    then,
                    otherwise,
                })
            }
            Op::Match { table, scrutinees } => {
                let scrutinees = scrutinees.into_iter().map(|id| self.resolve(id)).collect();
                self.optimize_table(table, local)?;
                Some(Op::Match { table, scrutinees })
            }
            Op::Fold {
                list,
                init,
                acc,
                elem,
                mut step,
            } => {
                let list = self.resolve(list);
                let init = self.resolve(init);
                let new_acc = self.alloc()?;
                let new_elem = self.alloc()?;
                self.remap.insert(acc, new_acc);
                self.remap.insert(elem, new_elem);
                self.optimize_block(&mut step, local)?;
                Some(Op::Fold {
                    list,
                    init,
                    acc: new_acc,
                    elem: new_elem,
                    step,
                })
            }
            Op::AgreeBy {
                list,
                fields,
                elem,
                mut step,
            } => {
                let list = self.resolve(list);
                let new_elem = self.alloc()?;
                self.remap.insert(elem, new_elem);
                self.optimize_block(&mut step, local)?;
                Some(Op::AgreeBy {
                    list,
                    fields,
                    elem: new_elem,
                    step,
                })
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::ListQuery { .. }
            | Op::Tally { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Some(op),
        }
    }

    fn optimize_table(
        &mut self,
        table_id: TableId,
        local: &BTreeMap<Vec<u8>, ValueId>,
    ) -> Option<()> {
        if !self.visited_tables.insert(table_id) {
            return Some(());
        }
        let idx = usize::try_from(table_id.raw()).ok()?;
        let mut table = self.tables.get(idx)?.clone();
        for arm in table.arms.iter_mut() {
            let arm_seen = if let Some(guard) = &mut arm.guard {
                self.optimize_block(guard, local)?
            } else {
                local.clone()
            };
            self.optimize_block(&mut arm.body, &arm_seen)?;
        }
        if let Some(slot) = self.tables.get_mut(idx) {
            *slot = table;
        }
        Some(())
    }

    fn rewrite_leaf(&self, op: Op) -> Op {
        match op {
            Op::Const { value } => Op::Const { value },
            Op::Param { param } => Op::Param { param },
            Op::Read { path } => Op::Read { path },
            Op::Exists { path } => Op::Exists { path },
            Op::Un { fun, arg } => Op::Un {
                fun,
                arg: self.resolve(arg),
            },
            Op::Bin { fun, lhs, rhs } => Op::Bin {
                fun,
                lhs: self.resolve(lhs),
                rhs: self.resolve(rhs),
            },
            Op::Div {
                num,
                den,
                rounding,
                scale,
            } => Op::Div {
                num: self.resolve(num),
                den: self.resolve(den),
                rounding,
                scale,
            },
            Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. } => self.rewrite_temporal_leaf(op),
            Op::StartsWith { text, prefix } => Op::StartsWith {
                text: self.resolve(text),
                prefix: self.resolve(prefix),
            },
            Op::Take { text, count } => Op::Take {
                text: self.resolve(text),
                count,
            },
            Op::Tokens {
                text,
                max_count,
                max_bytes,
            } => Op::Tokens {
                text: self.resolve(text),
                max_count,
                max_bytes,
            },
            Op::ListConcat { lhs, rhs } => Op::ListConcat {
                lhs: self.resolve(lhs),
                rhs: self.resolve(rhs),
            },
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => Op::ScaledBinary {
                fun,
                lhs: self.resolve(lhs),
                rhs: self.resolve(rhs),
                scale,
                rounding,
            },
            Op::ListQuery { .. }
            | Op::Tally { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::ReadSetting { .. }
            | Op::Unwrap { .. } => self.rewrite_collection_leaf(op),
            Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. } => op,
        }
    }

    fn rewrite_temporal_leaf(&self, op: Op) -> Op {
        match op {
            Op::DateAddMonths { date, months, mode } => Op::DateAddMonths {
                date: self.resolve(date),
                months: self.resolve(months),
                mode,
            },
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => Op::IntervalsOverlap {
                a_start: self.resolve(a_start),
                a_end: self.resolve(a_end),
                b_start: self.resolve(b_start),
                b_end: self.resolve(b_end),
            },
            Op::DaysBetween { from, to } => Op::DaysBetween {
                from: self.resolve(from),
                to: self.resolve(to),
            },
            Op::SecondsBetween { from, to } => Op::SecondsBetween {
                from: self.resolve(from),
                to: self.resolve(to),
            },
            Op::AddDays { date, days } => Op::AddDays {
                date: self.resolve(date),
                days: self.resolve(days),
            },
            Op::AddSeconds { instant, seconds } => Op::AddSeconds {
                instant: self.resolve(instant),
                seconds: self.resolve(seconds),
            },
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => Op::ResolveLocalTimestamp {
                local: self.resolve(local),
                zone: self.resolve(zone),
                policy: self.resolve(policy),
            },
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::ListQuery { .. }
            | Op::Tally { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::ReadSetting { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. } => op,
        }
    }

    fn rewrite_collection_leaf(&self, op: Op) -> Op {
        match op {
            Op::ListQuery { list, query } => Op::ListQuery {
                list: self.resolve(list),
                query: match query {
                    ListQuery::At { index } => ListQuery::At {
                        index: self.resolve(index),
                    },
                    ListQuery::HasKey { key } => ListQuery::HasKey {
                        key: self.resolve(key),
                    },
                    ListQuery::Lookup { key, select } => ListQuery::Lookup {
                        key: self.resolve(key),
                        select,
                    },
                    ListQuery::DistinctCount { fields } => ListQuery::DistinctCount { fields },
                },
            },
            Op::Tally {
                list,
                filter,
                measure,
            } => Op::Tally {
                list: self.resolve(list),
                filter: filter.map(|f| TallyFilter {
                    field: f.field,
                    cmp: f.cmp,
                    rhs: self.resolve(f.rhs),
                }),
                measure: match measure {
                    TallyMeasure::Count {} => TallyMeasure::Count {},
                    TallyMeasure::SumCompare { field, cmp, rhs } => TallyMeasure::SumCompare {
                        field,
                        cmp,
                        rhs: self.resolve(rhs),
                    },
                },
            },
            Op::Unwrap { value } => Op::Unwrap {
                value: self.resolve(value),
            },
            Op::Record { fields } => Op::Record {
                fields: fields
                    .into_iter()
                    .map(|(k, v)| (k, self.resolve(v)))
                    .collect(),
            },
            Op::List { items } => Op::List {
                items: items.into_iter().map(|id| self.resolve(id)).collect(),
            },
            Op::Field { record, field } => Op::Field {
                record: self.resolve(record),
                field,
            },
            Op::ReadSetting { key, as_of } => Op::ReadSetting {
                key,
                as_of: as_of.map(|id| self.resolve(id)),
            },
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. } => op,
        }
    }
}

fn direct_operands(op: &Op) -> Vec<ValueId> {
    match op {
        Op::Const { .. } | Op::Param { .. } | Op::Read { .. } | Op::Exists { .. } => Vec::new(),
        Op::Un { arg, .. }
        | Op::Take { text: arg, .. }
        | Op::Tokens { text: arg, .. }
        | Op::Unwrap { value: arg }
        | Op::Field { record: arg, .. }
        | Op::Declassify { value: arg, .. }
        | Op::Endorse { value: arg, .. } => vec![*arg],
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
        | Op::ScaledBinary { lhs, rhs, .. } => vec![*lhs, *rhs],
        Op::IntervalsOverlap {
            a_start,
            a_end,
            b_start,
            b_end,
        } => vec![*a_start, *a_end, *b_start, *b_end],
        Op::ResolveLocalTimestamp {
            local,
            zone,
            policy,
        } => vec![*local, *zone, *policy],
        Op::ListQuery { list, query } => {
            let mut ids = vec![*list];
            if let Some(arg) = query.operand() {
                ids.push(arg);
            }
            ids
        }
        Op::Tally {
            list,
            filter,
            measure,
        } => {
            let mut ids = vec![*list];
            if let Some(f) = filter {
                ids.push(f.rhs);
            }
            if let TallyMeasure::SumCompare { rhs, .. } = measure {
                ids.push(*rhs);
            }
            ids
        }
        Op::Record { fields } => fields.values().copied().collect(),
        Op::List { items }
        | Op::Match {
            scrutinees: items, ..
        } => items.clone(),
        Op::ReadSetting { as_of, .. } => as_of.iter().copied().collect(),
        Op::If { cond, .. } => vec![*cond],
        Op::Fold { list, init, .. } => vec![*list, *init],
        Op::AgreeBy { list, .. } => vec![*list],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::PropertyId;
    use norn_ir::v2::core::{BinOp, Literal, ReadPath};
    use norn_ir::v2::ty::{CoreType, IntRange};

    fn int_ty(lo: i64, hi: i64) -> CoreType {
        CoreType::Int(IntRange { lo, hi })
    }

    fn read_x(id: u32) -> Let {
        Let {
            id: ValueId::from_raw(id),
            ty: int_ty(-10, 10),
            op: Op::Read {
                path: ReadPath {
                    alias: "a".to_owned(),
                    hops: Vec::new(),
                    property: PropertyId("x".to_owned()),
                },
            },
        }
    }

    fn check_basic_dedup_and_idempotence() {
        let mut prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    read_x(0),
                    read_x(1),
                    Let {
                        id: ValueId::from_raw(2),
                        ty: CoreType::Bool,
                        op: Op::Bin {
                            fun: BinOp::Eq,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        };
        deduplicate(&mut prog);
        assert_eq!(prog.body.lets.len(), 2);
        assert_eq!(prog.body.result, ValueId::from_raw(1));
        let once = prog.clone();
        deduplicate(&mut prog);
        assert_eq!(prog, once);
    }

    fn check_audit_multiplicity_preserved() {
        let mut prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    read_x(0),
                    Let {
                        id: ValueId::from_raw(1),
                        ty: int_ty(-10, 10),
                        op: Op::Declassify {
                            value: ValueId::from_raw(0),
                            rule: "m/p".to_owned(),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: int_ty(-10, 10),
                        op: Op::Declassify {
                            value: ValueId::from_raw(0),
                            rule: "m/p".to_owned(),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(3),
                        ty: CoreType::Bool,
                        op: Op::Bin {
                            fun: BinOp::Eq,
                            lhs: ValueId::from_raw(1),
                            rhs: ValueId::from_raw(2),
                        },
                    },
                ],
                result: ValueId::from_raw(3),
            },
        };
        deduplicate(&mut prog);
        let decl_count = prog
            .body
            .lets
            .iter()
            .filter(|l| matches!(l.op, Op::Declassify { .. }))
            .count();
        assert_eq!(decl_count, 2);
    }

    fn check_sibling_branches_isolated() {
        let mut prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: CoreType::Bool,
                        op: Op::Const {
                            value: Literal::Bool(true),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: int_ty(-10, 10),
                        op: Op::If {
                            cond: ValueId::from_raw(0),
                            then: Block {
                                lets: vec![read_x(2)],
                                result: ValueId::from_raw(2),
                            },
                            otherwise: Block {
                                lets: vec![read_x(3)],
                                result: ValueId::from_raw(3),
                            },
                        },
                    },
                ],
                result: ValueId::from_raw(1),
            },
        };
        deduplicate(&mut prog);
        let if_binding = prog.body.lets.get(1);
        assert!(matches!(
            if_binding,
            Some(Let {
                op: Op::If { .. },
                ..
            })
        ));
        if let Some(Let {
            op: Op::If {
                then, otherwise, ..
            },
            ..
        }) = if_binding
        {
            assert_eq!(then.lets.len(), 1);
            assert_eq!(otherwise.lets.len(), 1);
            assert_ne!(then.result, otherwise.result);
        }
    }

    #[test]
    fn deduplicates_identical_bindings_is_idempotent_and_preserves_audit_and_siblings() {
        norn_testkit::finite::check_property([0_u8, 1, 2], |case| match case {
            0 => check_basic_dedup_and_idempotence(),
            1 => check_audit_multiplicity_preserved(),
            _ => check_sibling_branches_isolated(),
        });
    }
}
