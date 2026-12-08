//! A hash-consed decision DAG compiled under a node budget, and the cursor
//! that steps it while the caller answers guards.
//!
//! `first` and `unique` tables select one arm; a `collect` table compiles to
//! leaves listing every arm whose patterns hold, evaluated by
//! [`eval_match_all`] in arm order.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::idx::{ArmId, Idx};
use norn_ir::v2::matching::{HitPolicyV3, MatchTable};

use crate::analyze::{Budget, Exhausted, classes};
use crate::domain::{AtomSet, Dom, Matrix, arm_id};
use crate::{MatchError, Value};

/// One DAG node. Children always have smaller ids than their parent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    /// Selects the arm, or no arm.
    Leaf(Option<ArmId>),
    /// Every pattern of `arm` holds: select it if its guard holds, else go on
    /// at `otherwise`.
    Guard { arm: ArmId, otherwise: u32 },
    /// Branch on the atom of one column. Branch sets are disjoint and cover
    /// every atom the path to this node leaves possible.
    Test {
        column: usize,
        branches: Vec<(AtomSet, u32)>,
    },
    /// `collect`: every listed arm's patterns hold, in arm order; an arm
    /// flagged guarded is selected only when its guard holds.
    Collect(Vec<(ArmId, bool)>),
}

/// One step of evaluating a compiled match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalStep {
    /// Every pattern of the arm holds; answer its guard with the next
    /// [`step_match`].
    Guard(ArmId),
    /// The arm is selected.
    Selected(ArmId),
    /// No arm matches.
    NoMatch,
}

/// A match table compiled to a decision DAG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMatch {
    collect: bool,
    doms: Vec<Dom>,
    nodes: Vec<Node>,
    root: u32,
    inspected: Vec<Vec<usize>>,
    inspected_all: Vec<usize>,
}

type MemoKey = (Vec<usize>, Vec<AtomSet>);

struct Builder<'m> {
    matrix: &'m Matrix,
    nodes: Vec<Node>,
    interned: BTreeMap<Node, u32>,
    memo: BTreeMap<MemoKey, u32>,
    expansions: usize,
    max_nodes: usize,
    work: Budget,
    collect: bool,
}

/// Membership tests each allowed node may spend splitting columns.
const WORK_PER_NODE: u64 = 4096;

fn row(matrix: &Matrix, at: usize) -> &[AtomSet] {
    matrix.rows.get(at).map_or(&[][..], Vec::as_slice)
}

impl Builder<'_> {
    fn too_large(&self) -> MatchError {
        MatchError::TooLarge {
            bound: u64::try_from(self.max_nodes).unwrap_or(u64::MAX),
        }
    }

    fn intern(&mut self, node: Node) -> Result<u32, MatchError> {
        if let Some(id) = self.interned.get(&node) {
            return Ok(*id);
        }
        if self.nodes.len() >= self.max_nodes {
            return Err(self.too_large());
        }
        let id = u32::try_from(self.nodes.len()).map_err(|_overflow| self.too_large())?;
        self.nodes.push(node.clone());
        self.interned.insert(node, id);
        Ok(id)
    }

    /// The node selecting among `rows` (arm positions in source order) for
    /// values whose atoms lie in `context`.
    fn build(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let key = (rows.to_vec(), context.to_vec());
        if let Some(id) = self.memo.get(&key) {
            return Ok(*id);
        }
        self.expansions = self.expansions.saturating_add(1);
        if self.expansions > self.max_nodes {
            return Err(self.too_large());
        }
        let id = if self.collect {
            self.expand_collect(rows, context)?
        } else {
            self.expand(rows, context)?
        };
        self.memo.insert(key, id);
        Ok(id)
    }

    fn expand(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let Some((first, rest)) = rows.split_first() else {
            return self.intern(Node::Leaf(None));
        };
        let matrix = self.matrix;
        let first_row = row(matrix, *first);
        let mut open = None;
        for (col, (possible, pattern)) in context.iter().zip(first_row).enumerate() {
            let work = possible
                .range_count()
                .saturating_add(pattern.range_count())
                .max(1);
            self.work
                .charge(work)
                .map_err(|Exhausted| self.too_large())?;
            if !possible.is_subset(pattern) {
                open = Some(col);
                break;
            }
        }
        let Some(column) = open else {
            let arm = arm_id(*first);
            if matrix.guarded.get(*first).copied().unwrap_or(false) {
                let otherwise = self.build(rest, context)?;
                return self.intern(Node::Guard { arm, otherwise });
            }
            return self.intern(Node::Leaf(Some(arm)));
        };
        self.split(rows, context, column)
    }

    /// The `collect` node for `rows` under `context`: rows that miss some
    /// column drop out, and a column some remaining row covers only in part
    /// is split until every remaining row holds whole.
    fn expand_collect(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let matrix = self.matrix;
        let mut live = Vec::new();
        let mut open = None;
        for at in rows {
            let pats = row(matrix, *at);
            let mut partial = None;
            let mut meets = true;
            for (col, (possible, pattern)) in context.iter().zip(pats).enumerate() {
                let work = possible
                    .range_count()
                    .saturating_add(pattern.range_count())
                    .max(1);
                self.work
                    .charge(work)
                    .map_err(|Exhausted| self.too_large())?;
                if !possible.intersects(pattern) {
                    meets = false;
                    break;
                }
                if partial.is_none() && !possible.is_subset(pattern) {
                    partial = Some(col);
                }
            }
            if meets {
                live.push(*at);
                open = open.or(partial);
            }
        }
        match open {
            Some(column) => self.split(&live, context, column),
            None => {
                let arms = live.into_iter().map(|at| {
                    let guarded = matrix.guarded.get(at).copied().unwrap_or(false);
                    (arm_id(at), guarded)
                });
                self.intern(Node::Collect(arms.collect()))
            }
        }
    }

    /// A test on `column` whose branches narrow `context` to the classes the
    /// patterns of `rows` induce on it.
    fn split(
        &mut self,
        rows: &[usize],
        context: &[AtomSet],
        column: usize,
    ) -> Result<u32, MatchError> {
        let matrix = self.matrix;
        let possible = context.get(column).cloned().unwrap_or_default();
        let sets: Vec<&AtomSet> = rows
            .iter()
            .filter_map(|at| row(matrix, *at).get(column))
            .collect();
        let split =
            classes(&possible, &sets, &mut self.work).map_err(|Exhausted| self.too_large())?;
        let mut branches: Vec<(AtomSet, u32)> = Vec::new();
        for class in split {
            let Some(atom) = class.first() else {
                continue;
            };
            let narrowed: Vec<usize> = rows
                .iter()
                .copied()
                .filter(|at| {
                    row(matrix, *at)
                        .get(column)
                        .is_some_and(|set| set.holds(atom))
                })
                .collect();
            let mut inner = context.to_vec();
            if let Some(slot) = inner.get_mut(column) {
                slot.clone_from(&class);
            }
            let child = self.build(&narrowed, &inner)?;
            if let Some(branch) = branches.iter_mut().find(|branch| branch.1 == child) {
                branch.0 = branch.0.union(&class);
            } else {
                branches.push((class, child));
            }
        }
        if let [(_, only)] = branches.as_slice() {
            return Ok(*only);
        }
        self.intern(Node::Test { column, branches })
    }
}

/// Compile `table` to a decision DAG of at most `max_nodes` nodes, also
/// spending at most `max_nodes` subproblem expansions and `max_nodes` × 4096
/// atom membership tests.
///
/// Arms keep source order: under `first` and `unique` the first arm whose
/// patterns hold is selected, and a guarded arm hands its guard to the
/// caller ([`EvalStep::Guard`]) and falls through when it fails. A `collect`
/// table selects every arm whose patterns and guard hold
/// ([`eval_match_all`]).
///
/// # Errors
///
/// [`MatchError::TooLarge`] when the DAG needs more nodes or expansions, or
/// the [`MatchError`] that makes the table ill-typed.
pub fn compile_match(table: &MatchTable, max_nodes: usize) -> Result<CompiledMatch, MatchError> {
    let collect = match table.hit_policy {
        HitPolicyV3::Collect => true,
        HitPolicyV3::First | HitPolicyV3::Unique => false,
    };
    let matrix = Matrix::new(table)?;
    let mut builder = Builder {
        matrix: &matrix,
        nodes: Vec::new(),
        interned: BTreeMap::new(),
        memo: BTreeMap::new(),
        expansions: 0,
        max_nodes,
        work: Budget::new(
            u64::try_from(max_nodes)
                .unwrap_or(u64::MAX)
                .saturating_mul(WORK_PER_NODE),
        ),
        collect,
    };
    let rows: Vec<usize> = (0..matrix.rows.len()).collect();
    let full = matrix.full();
    let root = builder.build(&rows, &full)?;
    let nodes = builder.nodes;
    let mut seen = BTreeSet::new();
    let mut inspected = Vec::with_capacity(matrix.rows.len());
    for row in &matrix.rows {
        for (column, (set, all)) in row.iter().zip(&full).enumerate() {
            if set != all {
                seen.insert(column);
            }
        }
        inspected.push(seen.iter().copied().collect());
    }
    Ok(CompiledMatch {
        collect,
        doms: matrix.doms,
        nodes,
        root,
        inspected,
        inspected_all: seen.into_iter().collect(),
    })
}

impl CompiledMatch {
    /// The number of distinct DAG nodes.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The scrutinee columns a source-order first-match evaluation depends on
    /// to reach `selected` (`None`: no arm): every column that some arm up to
    /// and including the selected one does not match whole. Values that agree
    /// on these columns, with the same guard answers, select the same arm.
    #[must_use]
    pub fn inspected_columns(&self, selected: Option<ArmId>) -> &[usize] {
        selected
            .and_then(|arm| usize::try_from(arm.raw()).ok())
            .and_then(|at| self.inspected.get(at))
            .unwrap_or(&self.inspected_all)
    }
}

/// An evaluation of one [`CompiledMatch`] over one scrutinee vector.
#[derive(Debug, Clone)]
pub struct MatchCursor<'c> {
    compiled: &'c CompiledMatch,
    atoms: Vec<u32>,
    node: u32,
    awaiting: Option<ArmId>,
    done: Option<EvalStep>,
}

impl<'c> MatchCursor<'c> {
    /// A cursor at the root of `compiled` for `values`, one per column.
    ///
    /// # Errors
    ///
    /// [`MatchError::CollectPolicy`] for a `collect` DAG (it selects many
    /// arms: use [`eval_match_all`]), or [`MatchError::ValueCount`] or
    /// [`MatchError::BadValue`] when `values` do not fit the table's columns.
    pub fn new(compiled: &'c CompiledMatch, values: &[Value]) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        Self::at_root(compiled, values)
    }

    fn at_root(compiled: &'c CompiledMatch, values: &[Value]) -> Result<Self, MatchError> {
        if values.len() != compiled.doms.len() {
            return Err(MatchError::ValueCount {
                expected: compiled.doms.len(),
                found: values.len(),
            });
        }
        let atoms = compiled
            .doms
            .iter()
            .zip(values)
            .enumerate()
            .map(|(column, (dom, value))| dom.atom_of(value).ok_or(MatchError::BadValue { column }))
            .collect::<Result<Vec<u32>, MatchError>>()?;
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            awaiting: None,
            done: None,
        })
    }
}

/// Advance `cursor` to its next [`EvalStep`]. `guard` answers the guard of
/// the previous [`EvalStep::Guard`] and must be `None` otherwise. A finished
/// cursor repeats its final step.
///
/// # Errors
///
/// [`MatchError::GuardProtocol`] when `guard` is given without a pending
/// guard or missing with one.
pub fn step_match(
    cursor: &mut MatchCursor<'_>,
    guard: Option<bool>,
) -> Result<EvalStep, MatchError> {
    if let Some(done) = cursor.done {
        return Ok(done);
    }
    match (cursor.awaiting, guard) {
        (Some(arm), Some(true)) => return Ok(*cursor.done.insert(EvalStep::Selected(arm))),
        (Some(_), Some(false)) => {
            cursor.awaiting = None;
            let Some(Node::Guard { otherwise, .. }) =
                cursor.compiled.nodes.get(node_at(cursor.node))
            else {
                return Err(MatchError::GuardProtocol);
            };
            cursor.node = *otherwise;
        }
        (Some(_), None) | (None, Some(_)) => return Err(MatchError::GuardProtocol),
        (None, None) => {}
    }
    loop {
        match cursor.compiled.nodes.get(node_at(cursor.node)) {
            Some(Node::Leaf(Some(arm))) => {
                return Ok(*cursor.done.insert(EvalStep::Selected(*arm)));
            }
            Some(Node::Leaf(None) | Node::Collect(_)) | None => {
                return Ok(*cursor.done.insert(EvalStep::NoMatch));
            }
            Some(Node::Guard { arm, .. }) => {
                cursor.awaiting = Some(*arm);
                return Ok(EvalStep::Guard(*arm));
            }
            Some(Node::Test { column, branches }) => {
                cursor.node = cursor
                    .atoms
                    .get(*column)
                    .and_then(|atom| branch_for(branches, *atom))
                    .ok_or(MatchError::BadValue { column: *column })?;
            }
        }
    }
}

fn branch_for(branches: &[(AtomSet, u32)], atom: u32) -> Option<u32> {
    branches
        .iter()
        .find(|branch| branch.0.holds(atom))
        .map(|branch| branch.1)
}

fn node_at(id: u32) -> usize {
    usize::try_from(id).unwrap_or(usize::MAX)
}

/// Evaluate `compiled` over `values` to the selected arm, asking `guard` for
/// each guard in source order.
///
/// # Errors
///
/// As [`MatchCursor::new`].
pub fn eval_match(
    compiled: &CompiledMatch,
    values: &[Value],
    mut guard: impl FnMut(ArmId) -> bool,
) -> Result<Option<ArmId>, MatchError> {
    let mut cursor = MatchCursor::new(compiled, values)?;
    let mut answer = None;
    loop {
        match step_match(&mut cursor, answer)? {
            EvalStep::Guard(arm) => answer = Some(guard(arm)),
            EvalStep::Selected(arm) => return Ok(Some(arm)),
            EvalStep::NoMatch => return Ok(None),
        }
    }
}

/// Evaluate `compiled` over `values` to every selected arm in arm order,
/// asking `guard` for each candidate guard in arm order: all matching arms
/// for a `collect` table, at most the one selected arm otherwise.
///
/// # Errors
///
/// [`MatchError::ValueCount`] or [`MatchError::BadValue`] when `values` do
/// not fit the table's columns.
pub fn eval_match_all(
    compiled: &CompiledMatch,
    values: &[Value],
    mut guard: impl FnMut(ArmId) -> bool,
) -> Result<Vec<ArmId>, MatchError> {
    if !compiled.collect {
        return eval_match(compiled, values, guard).map(|arm| arm.into_iter().collect());
    }
    let cursor = MatchCursor::at_root(compiled, values)?;
    let mut node = cursor.node;
    loop {
        match compiled.nodes.get(node_at(node)) {
            Some(Node::Collect(arms)) => {
                return Ok(arms
                    .iter()
                    .filter(|(arm, guarded)| !*guarded || guard(*arm))
                    .map(|(arm, _)| *arm)
                    .collect());
            }
            Some(Node::Test { column, branches }) => {
                node = cursor
                    .atoms
                    .get(*column)
                    .and_then(|atom| branch_for(branches, *atom))
                    .ok_or(MatchError::BadValue { column: *column })?;
            }
            Some(Node::Leaf(_) | Node::Guard { .. }) | None => return Ok(Vec::new()),
        }
    }
}
