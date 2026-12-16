#![doc = " A hash-consed decision DAG compiled under a node budget, and the cursor"]
#![doc = " that steps it while the caller answers guards."]
#![doc = ""]
#![doc = " `first` and `unique` tables select one arm; a `collect` table compiles to"]
#![doc = " leaves listing every arm whose patterns hold, evaluated by"]
#![doc = " [`eval_match_all`] in arm order."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::idx::{ArmId, Idx};
use norn_ir::v2::matching::{HitPolicyV3, MatchTable};

use crate::analyze::{Budget, Exhausted, classes};
use crate::domain::{AtomSet, Dom, Matrix, arm_id};
use crate::{MatchError, MatchScrutinee, Value};

#[doc = " Maximum column domain size eligible for an O(1) direct-indexed branch table."]
const DIRECT_TABLE_MAX_ATOMS: usize = 256;

#[doc = " Sentinel stored in [`Dispatch::Table`] for atoms unreachable at a node."]
const NO_TARGET: u32 = u32::MAX;

#[doc = " Inline stack capacity for cursor column atoms (avoids heap `Vec` for <= 8 columns)."]
const INLINE_COLUMNS: usize = 8;

#[doc = " How a [`Node::Test`] maps a column atom to its child node id."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Dispatch {
    #[doc = " Direct lookup by `atom` when the column domain has at most 256 atoms;"]
    #[doc = " unreachable atoms hold [`NO_TARGET`]."]
    Table(Vec<u32>),
    #[doc = " Sorted inclusive `(end_atom, target)` runs for wide domains (> 256 atoms),"]
    #[doc = " dispatched via O(log k) `partition_point`. Gaps carry [`NO_TARGET`]."]
    Ranges(Vec<(u32, u32)>),
}

#[doc = " One DAG node. Children always have smaller ids than their parent."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    #[doc = " Selects the arm, or no arm."]
    Leaf(Option<ArmId>),
    #[doc = " Every pattern of `arm` holds: select it if its guard holds, else go on"]
    #[doc = " at `otherwise`."]
    Guard { arm: ArmId, otherwise: u32 },
    #[doc = " Branch on the atom of one column."]
    Test { column: usize, dispatch: Dispatch },
    #[doc = " `collect`: every listed arm's patterns hold, in arm order; an arm"]
    #[doc = " flagged guarded is selected only when its guard holds."]
    Collect(Vec<(ArmId, bool)>),
}

#[doc = " One step of evaluating a compiled match."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalStep {
    #[doc = " Every pattern of the arm holds; answer its guard with the next"]
    #[doc = " [`step_match`]."]
    Guard(ArmId),
    #[doc = " The arm is selected."]
    Selected(ArmId),
    #[doc = " No arm matches."]
    NoMatch,
}

#[doc = " A match table compiled to a decision DAG."]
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

#[doc = " Membership tests each allowed node may spend splitting columns."]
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
        let id = u32::try_from(self.nodes.len())
            .ok()
            .filter(|&id| id != NO_TARGET)
            .ok_or_else(|| self.too_large())?;
        self.nodes.push(node.clone());
        self.interned.insert(node, id);
        Ok(id)
    }

    #[doc = " The node selecting among `rows` (arm positions in source order) for"]
    #[doc = " values whose atoms lie in `context`."]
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
        let mut necessary: Vec<usize> = Vec::new();
        for (col, (possible, pattern)) in context.iter().zip(first_row).enumerate() {
            let work = possible
                .range_count()
                .saturating_add(pattern.range_count())
                .max(1);
            self.work
                .charge(work)
                .map_err(|Exhausted| self.too_large())?;
            if !possible.is_subset(pattern) {
                necessary.push(col);
            }
        }
        let column = match necessary.as_slice() {
            [] => {
                let arm = arm_id(*first);
                if matrix.guarded.get(*first).copied().unwrap_or(false) {
                    let otherwise = self.build(rest, context)?;
                    return self.intern(Node::Guard { arm, otherwise });
                }
                return self.intern(Node::Leaf(Some(arm)));
            }
            [only] => *only,
            candidates => self.choose_column(candidates, rows, context)?,
        };
        self.split(rows, context, column)
    }

    #[doc = " Maranget necessary-column heuristic: among `candidates`, choose the"]
    #[doc = " column that discriminates the most active rows (most non-wildcard"]
    #[doc = " patterns relative to `context`), breaking ties by smallest total range"]
    #[doc = " complexity and then lowest column index for determinism."]
    fn choose_column(
        &mut self,
        candidates: &[usize],
        rows: &[usize],
        context: &[AtomSet],
    ) -> Result<usize, MatchError> {
        let matrix = self.matrix;
        let mut best_col = candidates.first().copied().unwrap_or(0);
        let mut best_score = (0_usize, usize::MAX);
        for &col in candidates {
            let Some(possible) = context.get(col) else {
                continue;
            };
            let mut non_wild = 0_usize;
            let mut range_sum = 0_usize;
            for &at in rows {
                let Some(pattern) = row(matrix, at).get(col) else {
                    continue;
                };
                let work = possible
                    .range_count()
                    .saturating_add(pattern.range_count())
                    .max(1);
                self.work
                    .charge(work)
                    .map_err(|Exhausted| self.too_large())?;
                if !possible.is_subset(pattern) {
                    non_wild = non_wild.saturating_add(1);
                    range_sum = range_sum.saturating_add(pattern.range_count());
                }
            }
            if non_wild > best_score.0 || (non_wild == best_score.0 && range_sum < best_score.1) {
                best_score = (non_wild, range_sum);
                best_col = col;
            }
        }
        Ok(best_col)
    }

    #[doc = " The `collect` node for `rows` under `context`: rows that miss some"]
    #[doc = " column drop out, and a column some remaining row covers only in part"]
    #[doc = " is split until every remaining row holds whole."]
    fn expand_collect(&mut self, rows: &[usize], context: &[AtomSet]) -> Result<u32, MatchError> {
        let matrix = self.matrix;
        let mut live = Vec::new();
        let mut col_counts = vec![0_usize; context.len()];
        for at in rows {
            let pats = row(matrix, *at);
            let mut meets = true;
            for (possible, pattern) in context.iter().zip(pats) {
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
            }
            if meets {
                for (col, (possible, pattern)) in context.iter().zip(pats).enumerate() {
                    if !possible.is_subset(pattern)
                        && let Some(slot) = col_counts.get_mut(col)
                    {
                        *slot = slot.saturating_add(1);
                    }
                }
                live.push(*at);
            }
        }
        let best_col = col_counts
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 0)
            .max_by(|(col_a, count_a), (col_b, count_b)| {
                count_a.cmp(count_b).then(col_b.cmp(col_a))
            })
            .map(|(col, _)| col);
        if let Some(column) = best_col {
            self.split(&live, context, column)
        } else {
            let arms = live.into_iter().map(|at| {
                let guarded = matrix.guarded.get(at).copied().unwrap_or(false);
                (arm_id(at), guarded)
            });
            self.intern(Node::Collect(arms.collect()))
        }
    }

    #[doc = " A test on `column` whose branches narrow `context` to the classes the"]
    #[doc = " patterns of `rows` induce on it."]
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
        let dom_len = matrix
            .doms
            .get(column)
            .and_then(|dom| usize::try_from(dom.len()).ok())
            .unwrap_or(usize::MAX);
        let dispatch = if dom_len <= DIRECT_TABLE_MAX_ATOMS {
            let mut targets = vec![NO_TARGET; dom_len];
            for (set, child) in branches {
                for atom in set.atoms() {
                    if let Some(slot) = usize::try_from(atom)
                        .ok()
                        .and_then(|idx| targets.get_mut(idx))
                    {
                        *slot = child;
                    }
                }
            }
            Dispatch::Table(targets)
        } else {
            let mut spans: Vec<(u32, u32, u32)> = Vec::new();
            for (set, child) in branches {
                for &(lo, hi) in set.ranges() {
                    spans.push((lo, hi, child));
                }
            }
            spans.sort_unstable_by_key(|span| span.0);
            let mut entries: Vec<(u32, u32)> = Vec::with_capacity(spans.len());
            let mut cursor = 0_u32;
            let mut cursor_done = false;
            for (lo, hi, child) in spans {
                if !cursor_done && lo > cursor {
                    let gap_end = lo.saturating_sub(1);
                    if let Some(last) = entries.last_mut()
                        && last.1 == NO_TARGET
                    {
                        last.0 = gap_end;
                    } else {
                        entries.push((gap_end, NO_TARGET));
                    }
                }
                if let Some(last) = entries.last_mut()
                    && last.1 == child
                    && !cursor_done
                    && lo == cursor
                {
                    last.0 = hi;
                } else {
                    entries.push((hi, child));
                }
                if let Some(next) = hi.checked_add(1) {
                    cursor = next;
                } else {
                    cursor_done = true;
                }
            }
            Dispatch::Ranges(entries)
        };
        self.intern(Node::Test { column, dispatch })
    }
}

#[doc = " Compile `table` to a decision DAG of at most `max_nodes` nodes, also"]
#[doc = " spending at most `max_nodes` subproblem expansions and `max_nodes` × 4096"]
#[doc = " atom membership tests."]
#[doc = ""]
#[doc = " Arms keep source order: under `first` and `unique` the first arm whose"]
#[doc = " patterns hold is selected, and a guarded arm hands its guard to the"]
#[doc = " caller ([`EvalStep::Guard`]) and falls through when it fails. A `collect`"]
#[doc = " table selects every arm whose patterns and guard hold"]
#[doc = " ([`eval_match_all`])."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`MatchError::TooLarge`] when the DAG needs more nodes or expansions, or"]
#[doc = " the [`MatchError`] that makes the table ill-typed."]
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

#[doc = " Borrowed handle to one compiled column domain for zero-allocation scrutinee"]
#[doc = " atomization (including arbitrarily nested `Option` columns)."]
#[derive(Debug, Clone, Copy)]
pub struct MatchColumn<'a>(&'a Dom);

impl MatchColumn<'_> {
    #[doc = " Atom for a borrowed [`MatchScrutinee`]."]
    #[inline]
    #[must_use]
    pub fn atom_of_scrutinee(self, value: &MatchScrutinee<'_>) -> Option<u32> {
        self.0.atom_of_scrutinee(value)
    }

    #[doc = " Atom for a boolean scrutinee."]
    #[inline]
    #[must_use]
    pub fn atom_of_bool(self, flag: bool) -> Option<u32> {
        self.0.atom_of_bool(flag)
    }

    #[doc = " Atom for an integer scrutinee."]
    #[inline]
    #[must_use]
    pub fn atom_of_int(self, int: i64) -> Option<u32> {
        self.0.atom_of_int(int)
    }

    #[doc = " Atom for an exact decimal `(mantissa, scale)` scrutinee."]
    #[inline]
    #[must_use]
    pub fn atom_of_dec(self, mantissa: i128, scale: u8) -> Option<u32> {
        self.0.atom_of_dec(mantissa, scale)
    }

    #[doc = " Atom for an enum variant scrutinee."]
    #[inline]
    #[must_use]
    pub fn atom_of_enum(self, name: &str) -> Option<u32> {
        self.0.atom_of_enum(name)
    }

    #[doc = " Atom for a text scrutinee."]
    #[inline]
    #[must_use]
    pub fn atom_of_text(self, text: &str) -> Option<u32> {
        self.0.atom_of_text(text)
    }

    #[doc = " Atom for an absent optional value (`0` if this column is `Option`)."]
    #[inline]
    #[must_use]
    pub fn atom_of_absent(self) -> Option<u32> {
        self.0.opt_inner().map(|_| 0)
    }

    #[doc = " Inner column domain if this column is `Option`."]
    #[inline]
    #[must_use]
    pub fn opt_inner(self) -> Option<Self> {
        self.0.opt_inner().map(Self)
    }
}

impl CompiledMatch {
    #[doc = " The number of distinct DAG nodes."]
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[doc = " The number of scrutinee columns."]
    #[must_use]
    pub fn column_count(&self) -> usize {
        self.doms.len()
    }

    #[doc = " Whether this match was compiled for `HitPolicyV3::Collect`."]
    #[must_use]
    pub const fn is_collect(&self) -> bool {
        self.collect
    }

    #[doc = " The scrutinee columns a source-order first-match evaluation depends on"]
    #[doc = " to reach `selected` (`None`: no arm): every column that some arm up to"]
    #[doc = " and including the selected one does not match whole. Values that agree"]
    #[doc = " on these columns, with the same guard answers, select the same arm."]
    #[must_use]
    pub fn inspected_columns(&self, selected: Option<ArmId>) -> &[usize] {
        selected
            .and_then(|arm| usize::try_from(arm.raw()).ok())
            .and_then(|at| self.inspected.get(at))
            .unwrap_or(&self.inspected_all)
    }

    #[doc = " For a `collect` DAG, walk directly to the matching leaf's candidate arm"]
    #[doc = " list `&[(ArmId, bool)]` (in arm order, with `bool` indicating whether"]
    #[doc = " the arm has a guard) using a zero-allocation column atomization callback."]
    #[doc = ""]
    #[doc = " Unlike [`eval_match_all`], this returns the candidate slice so the caller"]
    #[doc = " can interleave guard evaluation, fuel accounting and body evaluation."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`MatchError::BadValue`] when any column atomization fails or falls"]
    #[doc = " outside the domain."]
    pub fn collect_candidates_from_atoms(
        &self,
        mut atom_of: impl FnMut(usize, MatchColumn<'_>) -> Option<u32>,
    ) -> Result<&[(ArmId, bool)], MatchError> {
        let atoms = build_atoms_from_fn(&self.doms, &mut atom_of)?;
        let mut node = self.root;
        loop {
            match self.nodes.get(node_at(node)) {
                Some(Node::Collect(arms)) => return Ok(arms.as_slice()),
                Some(Node::Test { column, dispatch }) => {
                    node = atoms
                        .get(*column)
                        .and_then(|atom| dispatch_for(dispatch, atom))
                        .ok_or(MatchError::BadValue { column: *column })?;
                }
                Some(Node::Leaf(_) | Node::Guard { .. }) | None => return Ok(&[]),
            }
        }
    }
}

fn build_atoms_from_fn(
    doms: &[Dom],
    atom_of: &mut impl FnMut(usize, MatchColumn<'_>) -> Option<u32>,
) -> Result<Atoms, MatchError> {
    if doms.len() <= INLINE_COLUMNS {
        let mut data = [0_u32; INLINE_COLUMNS];
        for (column, (dom, slot)) in doms.iter().zip(data.iter_mut()).enumerate() {
            *slot = atom_of(column, MatchColumn(dom)).ok_or(MatchError::BadValue { column })?;
        }
        let len = u8::try_from(doms.len()).unwrap_or(0);
        Ok(Atoms::Inline { data, len })
    } else {
        let mut vec = Vec::with_capacity(doms.len());
        for (column, dom) in doms.iter().enumerate() {
            vec.push(atom_of(column, MatchColumn(dom)).ok_or(MatchError::BadValue { column })?);
        }
        Ok(Atoms::Heap(vec))
    }
}

#[derive(Debug, Clone)]
enum Atoms {
    Inline {
        data: [u32; INLINE_COLUMNS],
        len: u8,
    },
    Heap(Vec<u32>),
}

impl Atoms {
    #[inline]
    fn get(&self, column: usize) -> Option<u32> {
        match self {
            Self::Inline { data, len } => {
                if column < usize::from(*len) {
                    data.get(column).copied()
                } else {
                    None
                }
            }
            Self::Heap(vec) => vec.get(column).copied(),
        }
    }
}

#[doc = " An evaluation of one [`CompiledMatch`] over one scrutinee vector."]
#[derive(Debug, Clone)]
pub struct MatchCursor<'c> {
    compiled: &'c CompiledMatch,
    atoms: Atoms,
    node: u32,
    awaiting: Option<ArmId>,
    done: Option<EvalStep>,
}

impl<'c> MatchCursor<'c> {
    #[doc = " A cursor at the root of `compiled` for `values`, one per column."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`MatchError::CollectPolicy`] for a `collect` DAG (it selects many"]
    #[doc = " arms: use [`eval_match_all`]), or [`MatchError::ValueCount`] or"]
    #[doc = " [`MatchError::BadValue`] when `values` do not fit the table's columns."]
    pub fn new(compiled: &'c CompiledMatch, values: &[Value]) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        Self::at_root(compiled, values)
    }

    #[doc = " A cursor at the root of `compiled` for borrowed [`MatchScrutinee`] values"]
    #[doc = " without allocating owned strings or decimal literals."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " As [`Self::new`]."]
    pub fn from_scrutinees(
        compiled: &'c CompiledMatch,
        values: &[MatchScrutinee<'_>],
    ) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        if values.len() != compiled.doms.len() {
            return Err(MatchError::ValueCount {
                expected: compiled.doms.len(),
                found: values.len(),
            });
        }
        let atoms = build_atoms_from_fn(&compiled.doms, &mut |column, dom| {
            values.get(column).and_then(|v| dom.atom_of_scrutinee(v))
        })?;
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            awaiting: None,
            done: None,
        })
    }

    #[doc = " A cursor at the root of `compiled` using a zero-allocation column"]
    #[doc = " atomization callback (supporting borrowed and arbitrarily nested"]
    #[doc = " `Option` values)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`MatchError::CollectPolicy`] for a `collect` DAG, or"]
    #[doc = " [`MatchError::BadValue`] when any column atomization fails."]
    pub fn from_atoms(
        compiled: &'c CompiledMatch,
        mut atom_of: impl FnMut(usize, MatchColumn<'_>) -> Option<u32>,
    ) -> Result<Self, MatchError> {
        if compiled.collect {
            return Err(MatchError::CollectPolicy);
        }
        let atoms = build_atoms_from_fn(&compiled.doms, &mut atom_of)?;
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            awaiting: None,
            done: None,
        })
    }

    fn at_root(compiled: &'c CompiledMatch, values: &[Value]) -> Result<Self, MatchError> {
        if values.len() != compiled.doms.len() {
            return Err(MatchError::ValueCount {
                expected: compiled.doms.len(),
                found: values.len(),
            });
        }
        let atoms = if values.len() <= INLINE_COLUMNS {
            let mut data = [0_u32; INLINE_COLUMNS];
            for (column, ((dom, value), slot)) in compiled
                .doms
                .iter()
                .zip(values)
                .zip(data.iter_mut())
                .enumerate()
            {
                *slot = dom.atom_of(value).ok_or(MatchError::BadValue { column })?;
            }
            let len = u8::try_from(values.len()).unwrap_or(0);
            Atoms::Inline { data, len }
        } else {
            let vec = compiled
                .doms
                .iter()
                .zip(values)
                .enumerate()
                .map(|(column, (dom, value))| {
                    dom.atom_of(value).ok_or(MatchError::BadValue { column })
                })
                .collect::<Result<Vec<u32>, MatchError>>()?;
            Atoms::Heap(vec)
        };
        Ok(Self {
            compiled,
            atoms,
            node: compiled.root,
            awaiting: None,
            done: None,
        })
    }
}

#[doc = " Advance `cursor` to its next [`EvalStep`]. `guard` answers the guard of"]
#[doc = " the previous [`EvalStep::Guard`] and must be `None` otherwise. A finished"]
#[doc = " cursor repeats its final step."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`MatchError::GuardProtocol`] when `guard` is given without a pending"]
#[doc = " guard or missing with one."]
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
            Some(Node::Test { column, dispatch }) => {
                cursor.node = cursor
                    .atoms
                    .get(*column)
                    .and_then(|atom| dispatch_for(dispatch, atom))
                    .ok_or(MatchError::BadValue { column: *column })?;
            }
        }
    }
}

#[inline]
fn dispatch_for(dispatch: &Dispatch, atom: u32) -> Option<u32> {
    match dispatch {
        Dispatch::Table(targets) => usize::try_from(atom)
            .ok()
            .and_then(|idx| targets.get(idx).copied())
            .filter(|&target| target != NO_TARGET),
        Dispatch::Ranges(entries) => {
            let at = entries.partition_point(|&(end, _)| end < atom);
            entries
                .get(at)
                .map(|&(_, target)| target)
                .filter(|&target| target != NO_TARGET)
        }
    }
}

fn node_at(id: u32) -> usize {
    usize::try_from(id).unwrap_or(usize::MAX)
}

#[doc = " Evaluate `compiled` over `values` to the selected arm, asking `guard` for"]
#[doc = " each guard in source order."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`MatchCursor::new`]."]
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

#[doc = " Evaluate `compiled` over `values` to every selected arm in arm order,"]
#[doc = " asking `guard` for each candidate guard in arm order: all matching arms"]
#[doc = " for a `collect` table, at most the one selected arm otherwise."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`MatchError::ValueCount`] or [`MatchError::BadValue`] when `values` do"]
#[doc = " not fit the table's columns."]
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
            Some(Node::Test { column, dispatch }) => {
                node = cursor
                    .atoms
                    .get(*column)
                    .and_then(|atom| dispatch_for(dispatch, atom))
                    .ok_or(MatchError::BadValue { column: *column })?;
            }
            Some(Node::Leaf(_) | Node::Guard { .. }) | None => return Ok(Vec::new()),
        }
    }
}
