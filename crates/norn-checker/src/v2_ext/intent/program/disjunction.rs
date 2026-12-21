use norn_ir::v2::core::{Block, CoreProgram};
use norn_ir::v2::idx::ValueId;

use super::{
    Abs, BTreeMap, BTreeSet, BinOp, CoreType, FUEL_ERROR, Op, Program, ProgramFacts, Result,
    TurnFuel,
};
use crate::v2_ext::snapshot_env;

pub(in super::super) const MAX_TERMS: usize = 192;

pub(in super::super) fn leaves(program: &CoreProgram) -> Vec<ValueId> {
    let body = &program.body;
    if body.lets.len() > MAX_TERMS || !program.tables.is_empty() {
        return Vec::new();
    }
    let joins: BTreeMap<_, _> = body
        .lets
        .iter()
        .filter_map(|term| {
            if let Op::Bin {
                fun: BinOp::Or,
                lhs,
                rhs,
            } = &term.op
            {
                Some((term.id, [*lhs, *rhs]))
            } else {
                None
            }
        })
        .collect();
    if !joins.contains_key(&body.result) {
        return Vec::new();
    }
    let mut stack = vec![body.result];
    let mut seen = BTreeSet::new();
    let mut terms = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(pair) = joins.get(&id) {
            stack.extend(pair.iter().rev().copied());
        } else {
            terms.push(id);
        }
    }
    terms
}

pub(in super::super) fn slice(body: &Block, result: ValueId) -> Option<Block> {
    let mut live = BTreeSet::from([result]);
    let mut lets = Vec::new();
    for term in body.lets.iter().rev() {
        if !live.remove(&term.id) {
            continue;
        }
        if let Op::Bin { lhs, rhs, .. } = &term.op {
            live.extend([*lhs, *rhs]);
        } else if let Op::Un { arg, .. } = &term.op {
            live.insert(*arg);
        } else if !matches!(
            &term.op,
            Op::Read { .. } | Op::Param { .. } | Op::Const { .. }
        ) {
            return None;
        }
        lets.push(term.clone());
    }
    if !live.is_empty() {
        return None;
    }
    lets.reverse();
    Some(Block { lets, result })
}

pub(in super::super) struct Split {
    parts: Vec<Program>,
    total: usize,
}

impl Split {
    pub(in super::super) fn for_component<'a>(
        &'a self,
        original: &'a Program,
        fields: &super::Shape,
    ) -> (&'a [Program], usize) {
        if self.parts.is_empty()
            || (self.parts.len() != self.total
                && original.read_fields().all(|key| fields.contains_key(key)))
        {
            (std::slice::from_ref(original), 1)
        } else {
            (&self.parts, self.total)
        }
    }
}

impl Program {
    fn branch(&self, core: &CoreProgram, body: Block) -> Option<Self> {
        let old = self.facts.admitted().read_types();
        let context = snapshot_env(old.keys().map(|path| path.alias.clone()));
        let mut branch = core.clone();
        branch.body = body;
        let facts = ProgramFacts::admit(branch, &context).ok()?;
        if !facts.total() || facts.admitted().range() != &Abs::Bool {
            return None;
        }
        let mut reads = BTreeSet::new();
        let mut peers = BTreeMap::new();
        for (path, ty) in facts.admitted().read_types() {
            if old.get(path) != Some(ty) {
                return None;
            }
            if self.reads.contains(path) {
                reads.insert(path.clone());
            } else {
                peers.insert(path.clone(), self.peers.get(path)?.clone());
            }
        }
        Some(Self {
            id: self.id.clone(),
            output: CoreType::Bool,
            facts,
            reads,
            peers,
            read_conversions: BTreeMap::new(),
        })
    }

    pub(in super::super) fn split_refusal(
        &self,
        remaining: &mut usize,
        fuel: &mut TurnFuel,
    ) -> Result<Split> {
        let mut split = Split {
            parts: Vec::new(),
            total: 0,
        };
        if *remaining < 2 || self.output != CoreType::Bool || self.has_read_conversions() {
            return Ok(split);
        }
        let core = self.total_program()?;
        if !core.body.lets.iter().any(|term| {
            term.id == core.body.result && matches!(&term.op, Op::Bin { fun: BinOp::Or, .. })
        }) {
            return Ok(split);
        }
        let mut terms = 0usize;
        super::each_op(core, &mut |_| terms = terms.saturating_add(1));
        let work = u64::try_from(terms).map_err(|_err| FUEL_ERROR)?;
        fuel.charge(work).map_err(|_err| FUEL_ERROR)?;
        if terms > MAX_TERMS {
            return Ok(split);
        }
        let outputs = leaves(core);
        if outputs.len() < 2 || outputs.len() > *remaining {
            return Ok(split);
        }
        split.total = outputs.len();
        for output in outputs {
            fuel.charge(work).map_err(|_err| FUEL_ERROR)?;
            if let Some(branch) =
                slice(&core.body, output).and_then(|block| self.branch(core, block))
            {
                *remaining = remaining.saturating_sub(1);
                split.parts.push(branch);
            }
        }
        Ok(split)
    }
}
