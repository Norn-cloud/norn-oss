//! Two-stage recursive Datalog over governed Arrow batches. Stage one loads
//! thin edge columns into `datafox`; stage two evaluates the recursive program
//! to its fixpoint and hands the derived tuples back to `DataFusion` as a typed,
//! labelled `MemTable`. `DataFusion` never runs inside the fixpoint.
//!
//! After parsing, charge every inline fact and every required Arrow row
//! before loading tuples. Check acyclic inputs on their first two columns.
//! The output limit applies after the fixpoint and does not bound intermediate work.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use datafox::{
    Clause, DatafoxEnvironment, FactId, HeadTerm, InMemoryPreparedQueryStorage, InMemoryStorage,
    NumberedFactsBuilder, Program, Term, Value, evaluate_in, parse_program,
};
use datafusion::arrow::array::{
    Array, ArrayRef, Int64Array, StringArray, StringViewArray, StringViewBuilder,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::datasource::MemTable;
use datafusion::prelude::SessionContext;
use norn_ir::v2::label::LabelSet;

use crate::snapshot_bus::{
    LABEL_METADATA_KEY, ROWS_LABEL_METADATA_KEY, bottom_label_json, label_join, label_json,
};

const MAX_PROGRAM_CACHE_ENTRIES: usize = 128;

/// One governed input relation: `columns` of `batch`, in order, become the
/// tuples of `predicate`.
#[derive(Debug, Clone, Copy)]
pub struct DatalogRelation<'a> {
    pub predicate: &'a str,
    pub batch: &'a RecordBatch,
    pub columns: &'a [&'a str],
    pub acyclic: bool,
}

/// The Arrow type of one derived column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatalogColumnType {
    Int64,
    Text,
}

/// The derived relation to materialize and its typed column names.
#[derive(Debug, Clone, Copy)]
pub struct DatalogOutput<'a> {
    pub predicate: &'a str,
    pub columns: &'a [(&'a str, DatalogColumnType)],
}

/// Fail-closed work bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatalogBudget {
    /// All program facts plus required Arrow rows, before deduplication.
    pub max_input_facts: usize,
    pub max_output_rows: usize,
}

impl DatalogBudget {
    /// A budget of `max_input_facts` loaded facts and `max_output_rows` derived rows.
    #[must_use]
    pub const fn new(max_input_facts: usize, max_output_rows: usize) -> Self {
        Self {
            max_input_facts,
            max_output_rows,
        }
    }
}

/// Why the bridge refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    Ungoverned { predicate: String, column: String },
    UnknownColumn { predicate: String, column: String },
    UnsupportedColumn { predicate: String, column: String },
    NullValue { predicate: String, column: String },
    InputBudget { limit: usize },
    OutputBudget { limit: usize, derived: usize },
    Cycle { predicate: String, node: String },
    Program(String),
    OutputShape { predicate: String, column: String },
    Arrow(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "datalog bridge refused: {self:?}")
    }
}

impl std::error::Error for BridgeError {}

/// Derived tuples in sorted order, labelled with the join of every input
/// relation the output predicate depends on.
#[derive(Debug, Clone)]
pub struct RecursiveBatch {
    pub batch: RecordBatch,
    pub label: LabelSet,
    /// Total charged to the input budget, including repeated fact declarations.
    pub input_facts: usize,
}

impl RecursiveBatch {
    /// Register the derived batch as `DataFusion` table `name`.
    pub fn register(&self, ctx: &SessionContext, name: &str) -> Result<(), BridgeError> {
        let table = MemTable::try_new(self.batch.schema(), vec![vec![self.batch.clone()]])
            .map_err(|err| BridgeError::Arrow(err.to_string()))?;
        ctx.register_table(name, Arc::new(table))
            .map_err(|err| BridgeError::Arrow(err.to_string()))?;
        Ok(())
    }
}

struct CachedProgram {
    program: Program,
    env: DatafoxEnvironment,
    defined: BTreeSet<String>,
    arities: BTreeMap<String, usize>,
}

fn program_cache() -> &'static Mutex<HashMap<String, Arc<CachedProgram>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<CachedProgram>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_program(source: &str) -> Result<Arc<CachedProgram>, BridgeError> {
    if let Ok(guard) = program_cache().lock()
        && let Some(entry) = guard.get(source)
    {
        return Ok(Arc::clone(entry));
    }
    let program = parse_program(source).map_err(|err| BridgeError::Program(err.to_string()))?;
    let arities = program
        .arities()
        .map_err(|err| BridgeError::Program(err.to_string()))?;
    let defined = program.defined().into_iter().map(str::to_owned).collect();
    let env = DatafoxEnvironment::builder()
        .with_prepared_query_storage(InMemoryPreparedQueryStorage::default())
        .build();
    let entry = Arc::new(CachedProgram {
        program,
        env,
        defined,
        arities,
    });
    if let Ok(mut guard) = program_cache().lock() {
        if guard.len() >= MAX_PROGRAM_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(source.to_owned(), Arc::clone(&entry));
    }
    Ok(entry)
}

#[derive(Clone, Copy)]
enum ArrowCol<'a> {
    Int64(&'a Int64Array),
    Utf8View(&'a StringViewArray),
    Utf8(&'a StringArray),
}

impl<'a> ArrowCol<'a> {
    fn from_relation(relation: &DatalogRelation<'a>, column: &str) -> Result<Self, BridgeError> {
        let (predicate, name) = relation_error(relation, column);
        let array =
            relation
                .batch
                .column_by_name(column)
                .ok_or_else(|| BridgeError::UnknownColumn {
                    predicate: predicate.clone(),
                    column: name.clone(),
                })?;
        if array.null_count() > 0 {
            return Err(BridgeError::NullValue {
                predicate,
                column: name,
            });
        }
        let any = array.as_any();
        if let Some(ints) = any.downcast_ref::<Int64Array>() {
            return Ok(Self::Int64(ints));
        }
        if let Some(text) = any.downcast_ref::<StringViewArray>() {
            return Ok(Self::Utf8View(text));
        }
        if let Some(text) = any.downcast_ref::<StringArray>() {
            return Ok(Self::Utf8(text));
        }
        Err(BridgeError::UnsupportedColumn {
            predicate,
            column: name,
        })
    }

    fn node_at(self, row: usize) -> RawNode<'a> {
        match self {
            Self::Int64(ints) => RawNode::Int(ints.value(row)),
            Self::Utf8View(text) => RawNode::Text(text.value(row)),
            Self::Utf8(text) => RawNode::Text(text.value(row)),
        }
    }

    fn intern(self, row: usize, builder: &mut NumberedFactsBuilder) -> FactId {
        match self {
            Self::Int64(ints) => builder.int(ints.value(row)),
            Self::Utf8View(text) => builder.str(text.value(row)),
            Self::Utf8(text) => builder.str(text.value(row)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum RawNode<'a> {
    Int(i64),
    Text(&'a str),
}

impl RawNode<'_> {
    fn to_text(self) -> String {
        match self {
            Self::Int(int) => int.to_string(),
            Self::Text(text) => text.to_owned(),
        }
    }
}

fn idx_u32(v: u32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

type LoadedRelation<'a> = (&'a DatalogRelation<'a>, Vec<ArrowCol<'a>>);

fn load_relations<'a>(
    relations: &[&'a DatalogRelation<'a>],
    label: &mut LabelSet,
) -> Result<(Vec<LoadedRelation<'a>>, bool), BridgeError> {
    let mut require_acyclic = false;
    let mut loaded = Vec::with_capacity(relations.len());
    for &relation in relations {
        if relation.acyclic {
            if relation.columns.len() < 2 {
                return Err(BridgeError::Program(format!(
                    "acyclic relation {:?} requires at least 2 columns",
                    relation.predicate
                )));
            }
            require_acyclic = true;
        }
        *label = label_join(label, &relation_label(relation)?);
        let cols = relation
            .columns
            .iter()
            .map(|c| ArrowCol::from_relation(relation, c))
            .collect::<Result<Vec<_>, _>>()?;
        loaded.push((relation, cols));
    }
    Ok((loaded, require_acyclic))
}

struct DenseGraph<'a> {
    nodes: Vec<RawNode<'a>>,
    offsets: Vec<u32>,
    targets: Vec<u32>,
    indegree: Vec<u32>,
}

impl<'a> DenseGraph<'a> {
    fn build(
        predicate: &str,
        relations: &[(&DatalogRelation<'a>, Vec<ArrowCol<'a>>)],
    ) -> Result<Self, BridgeError> {
        let total_rows: usize = relations.iter().map(|(r, _)| r.batch.num_rows()).sum();
        let mut ids: HashMap<RawNode<'a>, u32> = HashMap::with_capacity(total_rows);
        let mut nodes: Vec<RawNode<'a>> = Vec::with_capacity(total_rows);
        let mut raw_edges: Vec<(u32, u32)> = Vec::with_capacity(total_rows);
        for (relation, cols) in relations {
            let (Some(col0), Some(col1)) = (cols.first(), cols.get(1)) else {
                return Err(BridgeError::Program(format!(
                    "acyclic relation {predicate:?} requires at least 2 columns"
                )));
            };
            for row in 0..relation.batch.num_rows() {
                let from = intern_node(&mut ids, &mut nodes, col0.node_at(row))?;
                let to = intern_node(&mut ids, &mut nodes, col1.node_at(row))?;
                raw_edges.push((from, to));
            }
        }
        let n = nodes.len();
        let mut counts = vec![0_u32; n];
        for &(from, _) in &raw_edges {
            if let Some(c) = counts.get_mut(idx_u32(from)) {
                *c = c.saturating_add(1);
            }
        }
        let mut offsets = Vec::with_capacity(n.saturating_add(1));
        let mut sum = 0_u32;
        for &count in &counts {
            offsets.push(sum);
            sum = sum.saturating_add(count);
        }
        offsets.push(sum);

        let mut cursor = offsets.clone();
        let mut targets = vec![0_u32; idx_u32(sum)];
        for &(from, to) in &raw_edges {
            if let Some(pos) = cursor.get_mut(idx_u32(from)) {
                if let Some(dst) = targets.get_mut(idx_u32(*pos)) {
                    *dst = to;
                }
                *pos = pos.saturating_add(1);
            }
        }

        let mut indegree = vec![0_u32; n];
        let mut write = 0_usize;
        let to_u32_edge = |v: usize| {
            u32::try_from(v)
                .map_err(|_ovf| BridgeError::Arrow("graph exceeds u32 edge capacity".to_owned()))
        };
        for u in 0..n {
            let start = idx_u32(offsets.get(u).copied().unwrap_or(0));
            let end = idx_u32(offsets.get(u.saturating_add(1)).copied().unwrap_or(0));
            if let Some(slice) = targets.get_mut(start..end) {
                sort_u32_slice(slice);
            }
            if let Some(off) = offsets.get_mut(u) {
                *off = to_u32_edge(write)?;
            }
            let mut prev = None;
            for read in start..end {
                let Some(&v) = targets.get(read) else {
                    continue;
                };
                if prev == Some(v) {
                    continue;
                }
                prev = Some(v);
                if let Some(dst) = targets.get_mut(write) {
                    *dst = v;
                }
                write = write.saturating_add(1);
                if let Some(deg) = indegree.get_mut(idx_u32(v)) {
                    *deg = deg.saturating_add(1);
                }
            }
        }
        if let Some(last) = offsets.get_mut(n) {
            *last = to_u32_edge(write)?;
        }
        targets.truncate(write);
        Ok(Self {
            nodes,
            offsets,
            targets,
            indegree,
        })
    }

    fn neighbors(&self, u: usize) -> &[u32] {
        let start = idx_u32(self.offsets.get(u).copied().unwrap_or(0));
        let end = idx_u32(self.offsets.get(u.saturating_add(1)).copied().unwrap_or(0));
        self.targets.get(start..end).unwrap_or(&[])
    }

    fn check_acyclic(&self, predicate: &str) -> Result<(), BridgeError> {
        let mut indegree = self.indegree.clone();
        let mut ready: Vec<u32> = indegree
            .iter()
            .enumerate()
            .filter_map(|(i, &deg)| (deg == 0).then(|| u32::try_from(i).ok()).flatten())
            .collect();
        let mut visited = 0_usize;
        while let Some(u) = ready.pop() {
            visited = visited.saturating_add(1);
            for &v in self.neighbors(idx_u32(u)) {
                if let Some(deg) = indegree.get_mut(idx_u32(v)) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.push(v);
                    }
                }
            }
        }
        if visited == self.nodes.len() {
            return Ok(());
        }
        let min_node = indegree
            .iter()
            .enumerate()
            .filter(|(_, deg)| **deg > 0)
            .filter_map(|(i, _)| self.nodes.get(i).copied())
            .min();
        match min_node {
            Some(node) => Err(BridgeError::Cycle {
                predicate: predicate.to_owned(),
                node: node.to_text(),
            }),
            None => Ok(()),
        }
    }

    fn transitive_closure_batch(
        &self,
        output: &DatalogOutput<'_>,
        budget: DatalogBudget,
        label: &LabelSet,
    ) -> Result<RecordBatch, BridgeError> {
        let n = self.nodes.len();
        let mut order: Vec<u32> = (0..n).filter_map(|i| u32::try_from(i).ok()).collect();
        order
            .sort_unstable_by(|&a, &b| self.nodes.get(idx_u32(a)).cmp(&self.nodes.get(idx_u32(b))));
        let mut rank = vec![0_u32; n];
        for (pos, &node_id) in order.iter().enumerate() {
            if let Some(slot) = rank.get_mut(idx_u32(node_id)) {
                *slot = u32::try_from(pos).unwrap_or(u32::MAX);
            }
        }

        let mut seen = vec![0_u32; n];
        let mut stamp = 0_u32;
        let mut stack: Vec<u32> = Vec::new();
        let mut reached: Vec<u32> = Vec::new();
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        let mut derived = 0_usize;

        for &u in &order {
            if self.neighbors(idx_u32(u)).is_empty() {
                continue;
            }
            stamp = stamp.saturating_add(1);
            stack.clear();
            reached.clear();
            stack.push(u);
            while let Some(cur) = stack.pop() {
                for &nxt in self.neighbors(idx_u32(cur)) {
                    if let Some(s) = seen.get_mut(idx_u32(nxt))
                        && *s != stamp
                    {
                        *s = stamp;
                        reached.push(nxt);
                        stack.push(nxt);
                    }
                }
            }
            derived = derived.saturating_add(reached.len());
            if derived <= budget.max_output_rows {
                sort_by_rank(&mut reached, &rank);
                pairs.extend(reached.iter().map(|&v| (u, v)));
            }
        }
        if derived > budget.max_output_rows {
            return Err(BridgeError::OutputBudget {
                limit: budget.max_output_rows,
                derived,
            });
        }
        materialize_raw_pairs(output, &self.nodes, &pairs, label)
    }
}

fn sort_u32_slice(slice: &mut [u32]) {
    if slice.len() > 1 {
        slice.sort_unstable();
    }
}

fn sort_by_rank(reached: &mut [u32], rank: &[u32]) {
    if reached.len() > 1 {
        reached.sort_unstable_by_key(|&v| rank.get(idx_u32(v)).copied().unwrap_or(u32::MAX));
    }
}

fn intern_node<'a>(
    ids: &mut HashMap<RawNode<'a>, u32>,
    nodes: &mut Vec<RawNode<'a>>,
    node: RawNode<'a>,
) -> Result<u32, BridgeError> {
    if let Some(&id) = ids.get(&node) {
        return Ok(id);
    }
    let id = u32::try_from(nodes.len())
        .map_err(|_ovf| BridgeError::Arrow("graph exceeds u32 node capacity".to_owned()))?;
    nodes.push(node);
    ids.insert(node, id);
    Ok(id)
}

fn head_binary_vars(head: &datafox::Head) -> Option<(&str, &str)> {
    let [HeadTerm::Term(Term::Var(a)), HeadTerm::Term(Term::Var(b))] = head.args.as_slice() else {
        return None;
    };
    (a != b).then_some((a.as_str(), b.as_str()))
}

fn atom_binary_vars(clause: &Clause) -> Option<(&str, &str, &str)> {
    let Clause::Atom(atom) = clause else {
        return None;
    };
    let [Term::Var(a), Term::Var(b)] = atom.args.as_slice() else {
        return None;
    };
    Some((atom.predicate.as_str(), a.as_str(), b.as_str()))
}

/// Detect the exact 2-rule binary transitive closure pattern
/// `out(A, B) :- edge(A, B).` + `out(A, C) :- out(A, B), edge(B, C).`
/// (left-recursive, right-recursive, or non-linear) with no inline facts.
fn match_binary_tc<'a>(
    program: &'a Program,
    needed: &BTreeSet<String>,
    output: &DatalogOutput<'_>,
) -> Option<&'a str> {
    if !program.facts.is_empty() || needed.len() != 2 || output.columns.len() != 2 {
        return None;
    }
    let out_pred = output.predicate;
    let rules: Vec<&datafox::Rule> = program
        .rules
        .iter()
        .filter(|rule| rule.head.predicate == out_pred)
        .collect();
    if rules.len() != 2 {
        return None;
    }
    let (r0, r1) = (rules.first()?, rules.get(1)?);
    let (base, rec) = match (r0.body.len(), r1.body.len()) {
        (1, 2) => (*r0, *r1),
        (2, 1) => (*r1, *r0),
        _ => return None,
    };
    let (ba, bb) = head_binary_vars(&base.head)?;
    let (edge_pred, e0, e1) = atom_binary_vars(base.body.first()?)?;
    if edge_pred == out_pred || e0 != ba || e1 != bb {
        return None;
    }
    let (ra, rc) = head_binary_vars(&rec.head)?;
    let (p0, x0, y0) = atom_binary_vars(rec.body.first()?)?;
    let (p1, x1, y1) = atom_binary_vars(rec.body.get(1)?)?;
    let is_step = |lp: &str, lx: &str, ly: &str, rp: &str, rx: &str, ry: &str| {
        lx == ra
            && ry == rc
            && ly == rx
            && ly != ra
            && ly != rc
            && matches!(
                (
                    lp == out_pred,
                    lp == edge_pred,
                    rp == out_pred,
                    rp == edge_pred
                ),
                (true, false, false, true)
                    | (false, true, true, false)
                    | (true, false, true, false)
            )
    };
    if is_step(p0, x0, y0, p1, x1, y1) || is_step(p1, x1, y1, p0, x0, y0) {
        Some(edge_pred)
    } else {
        None
    }
}

/// Load `inputs` into `datafox`, evaluate `program` to its fixpoint, and
/// materialize `output` as a labelled Arrow batch.
/// The program must define the output. Each external predicate it depends on,
/// including through negation, requires at least one labelled batch. Pass a
/// zero-row batch for a known empty relation. All batches must match the
/// predicate's arity and cannot also be program facts or rule heads.
pub fn evaluate_recursive(
    program: &str,
    inputs: &[DatalogRelation<'_>],
    output: &DatalogOutput<'_>,
    budget: DatalogBudget,
) -> Result<RecursiveBatch, BridgeError> {
    let cached = cached_program(program)?;
    let parsed = &cached.program;
    let needed = parsed.needed([output.predicate]);
    let mut label = LabelSet::default();
    let mut by_predicate: BTreeMap<&str, Vec<&DatalogRelation<'_>>> = BTreeMap::new();
    for relation in inputs {
        by_predicate
            .entry(relation.predicate)
            .or_default()
            .push(relation);
    }
    check_bindings(&cached, &needed, &by_predicate, output)?;
    let limit = budget.max_input_facts;
    let input_facts = std::iter::once(parsed.facts.len())
        .chain(
            needed
                .iter()
                .filter_map(|name| by_predicate.get(name.as_str()))
                .flatten()
                .map(|relation| relation.batch.num_rows()),
        )
        .try_fold(0_usize, |total, count| {
            total.checked_add(count).filter(|sum| *sum <= limit)
        })
        .ok_or(BridgeError::InputBudget { limit })?;

    if let Some(edge_pred) = match_binary_tc(parsed, &needed, output)
        && let Some(predicate_relations) = by_predicate.get(edge_pred)
    {
        let (loaded, require_acyclic) = load_relations(predicate_relations, &mut label)?;
        let graph = DenseGraph::build(edge_pred, &loaded)?;
        if require_acyclic {
            graph.check_acyclic(edge_pred)?;
        }
        let batch = graph.transitive_closure_batch(output, budget, &label)?;
        return Ok(RecursiveBatch {
            batch,
            label,
            input_facts,
        });
    }

    let mut builder = NumberedFactsBuilder::new();
    let mut row_buf: Vec<FactId> = Vec::new();
    for predicate in &needed {
        let Some(predicate_relations) = by_predicate.get(predicate.as_str()) else {
            continue;
        };
        let (loaded, require_acyclic) = load_relations(predicate_relations, &mut label)?;
        if require_acyclic {
            DenseGraph::build(predicate.as_str(), &loaded)?.check_acyclic(predicate.as_str())?;
        }
        for (relation, cols) in &loaded {
            let rows = relation.batch.num_rows();
            let arity = cols.len();
            if arity == 0 {
                for _ in 0..rows {
                    builder.push(predicate.as_str(), &[]);
                }
                continue;
            }
            row_buf.clear();
            row_buf.reserve(rows.saturating_mul(arity));
            for row in 0..rows {
                for col in cols {
                    row_buf.push(col.intern(row, &mut builder));
                }
            }
            builder.extend_rows(predicate.as_str(), arity, &row_buf);
        }
    }
    let storage = InMemoryStorage::from_numbered(builder.finish());
    let wanted = [output.predicate];
    let derived = evaluate_in(&cached.env, parsed, &storage, Some(&wanted))
        .map_err(|err| BridgeError::Program(err.to_string()))?;
    let tuples: BTreeSet<&Vec<Value>> = derived.tuples(output.predicate).iter().collect();
    if tuples.len() > budget.max_output_rows {
        return Err(BridgeError::OutputBudget {
            limit: budget.max_output_rows,
            derived: tuples.len(),
        });
    }
    let batch = materialize(output, &tuples, &label)?;
    Ok(RecursiveBatch {
        batch,
        label,
        input_facts,
    })
}

/// Datafox treats absent stored relations as empty. In particular a missing
/// negated relation would admit rows without carrying that input's markings.
fn check_bindings(
    cached: &CachedProgram,
    needed: &BTreeSet<String>,
    by_predicate: &BTreeMap<&str, Vec<&DatalogRelation<'_>>>,
    output: &DatalogOutput<'_>,
) -> Result<(), BridgeError> {
    if !cached.defined.contains(output.predicate) {
        return Err(BridgeError::Program(format!(
            "program does not define output predicate `{}`",
            output.predicate
        )));
    }
    for name in needed {
        let batches = by_predicate.get(name.as_str());
        match (is_defined(cached, name), batches) {
            (true, Some(_)) => {
                return Err(BridgeError::Program(format!(
                    "program defines governed input predicate `{name}`"
                )));
            }
            (false, None) => {
                return Err(BridgeError::Program(format!(
                    "missing governed input predicate `{name}`"
                )));
            }
            _ => {}
        }
        let arity = cached.arities.get(name).copied();
        if (name == output.predicate && Some(output.columns.len()) != arity)
            || batches
                .into_iter()
                .flatten()
                .any(|batch| Some(batch.columns.len()) != arity)
        {
            return Err(BridgeError::Program(format!(
                "column count differs from arity of predicate `{name}`"
            )));
        }
    }
    Ok(())
}

fn is_defined(cached: &CachedProgram, name: &str) -> bool {
    cached.defined.contains(name)
}

fn relation_error(relation: &DatalogRelation<'_>, column: &str) -> (String, String) {
    (relation.predicate.to_owned(), column.to_owned())
}

fn parse_label(raw: Option<&String>) -> Option<LabelSet> {
    let raw = raw?;
    if raw.as_str() == bottom_label_json() {
        return Some(LabelSet::default());
    }
    serde_json::from_str(raw).ok()
}

fn relation_label(relation: &DatalogRelation<'_>) -> Result<LabelSet, BridgeError> {
    let schema = relation.batch.schema_ref();
    let ungoverned = |column: &str| {
        let (predicate, column) = relation_error(relation, column);
        BridgeError::Ungoverned { predicate, column }
    };
    let mut label = parse_label(schema.metadata().get(ROWS_LABEL_METADATA_KEY))
        .ok_or_else(|| ungoverned(ROWS_LABEL_METADATA_KEY))?;
    for column in relation.columns {
        let field = schema.field_with_name(column).map_err(|_missing| {
            let (predicate, column) = relation_error(relation, column);
            BridgeError::UnknownColumn { predicate, column }
        })?;
        let column_label = parse_label(field.metadata().get(LABEL_METADATA_KEY))
            .ok_or_else(|| ungoverned(column))?;
        label = label_join(&label, &column_label);
    }
    Ok(label)
}

fn finish_batch(
    fields: Vec<Field>,
    arrays: Vec<ArrayRef>,
    row_count: usize,
    label: String,
) -> Result<RecordBatch, BridgeError> {
    let metadata = HashMap::from([(ROWS_LABEL_METADATA_KEY.to_owned(), label)]);
    let schema = Arc::new(Schema::new_with_metadata(fields, metadata));
    let options = RecordBatchOptions::new().with_row_count(Some(row_count));
    RecordBatch::try_new_with_options(schema, arrays, &options)
        .map_err(|err| BridgeError::Arrow(err.to_string()))
}

fn materialize_raw_pairs(
    output: &DatalogOutput<'_>,
    nodes: &[RawNode<'_>],
    pairs: &[(u32, u32)],
    label: &LabelSet,
) -> Result<RecordBatch, BridgeError> {
    let label = label_json(label).map_err(BridgeError::Arrow)?;
    let mut fields = Vec::with_capacity(output.columns.len());
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(output.columns.len());
    for (col_idx, (name, kind)) in output.columns.iter().enumerate() {
        let shape = || BridgeError::OutputShape {
            predicate: output.predicate.to_owned(),
            column: (*name).to_owned(),
        };
        let (array, data_type): (ArrayRef, DataType) = match kind {
            DatalogColumnType::Int64 => {
                let mut values = Vec::with_capacity(pairs.len());
                for &(u, v) in pairs {
                    let id = if col_idx == 0 { u } else { v };
                    match nodes.get(idx_u32(id)) {
                        Some(RawNode::Int(int)) => values.push(*int),
                        None | Some(RawNode::Text(_)) => return Err(shape()),
                    }
                }
                (Arc::new(Int64Array::from(values)), DataType::Int64)
            }
            DatalogColumnType::Text => {
                let mut builder = StringViewBuilder::with_capacity(pairs.len());
                for &(u, v) in pairs {
                    let id = if col_idx == 0 { u } else { v };
                    match nodes.get(idx_u32(id)) {
                        Some(RawNode::Text(text)) => builder.append_value(text),
                        None | Some(RawNode::Int(_)) => return Err(shape()),
                    }
                }
                (Arc::new(builder.finish()), DataType::Utf8View)
            }
        };
        let meta = HashMap::from([(LABEL_METADATA_KEY.to_owned(), label.clone())]);
        fields.push(Field::new(*name, data_type, false).with_metadata(meta));
        arrays.push(array);
    }
    finish_batch(fields, arrays, pairs.len(), label)
}

fn materialize(
    output: &DatalogOutput<'_>,
    tuples: &BTreeSet<&Vec<Value>>,
    label: &LabelSet,
) -> Result<RecordBatch, BridgeError> {
    let label = label_json(label).map_err(BridgeError::Arrow)?;
    if tuples
        .iter()
        .any(|tuple| tuple.len() != output.columns.len())
    {
        return Err(BridgeError::OutputShape {
            predicate: output.predicate.to_owned(),
            column: String::new(),
        });
    }
    let mut fields = Vec::with_capacity(output.columns.len());
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(output.columns.len());
    for (index, (name, kind)) in output.columns.iter().enumerate() {
        let shape = || BridgeError::OutputShape {
            predicate: output.predicate.to_owned(),
            column: (*name).to_owned(),
        };
        let cells = tuples.iter().map(|tuple| {
            if tuple.len() == output.columns.len() {
                tuple.get(index)
            } else {
                None
            }
        });
        let (array, data_type): (ArrayRef, DataType) = match kind {
            DatalogColumnType::Int64 => {
                let values: Option<Vec<i64>> = cells
                    .map(|cell| match cell? {
                        Value::Integer(int) => Some(*int),
                        Value::String(_) => None,
                    })
                    .collect();
                let values = values.ok_or_else(shape)?;
                (Arc::new(Int64Array::from(values)), DataType::Int64)
            }
            DatalogColumnType::Text => {
                let mut builder = StringViewBuilder::with_capacity(tuples.len());
                for cell in cells {
                    match cell {
                        Some(Value::String(text)) => builder.append_value(text.as_ref()),
                        None | Some(Value::Integer(_)) => return Err(shape()),
                    }
                }
                (Arc::new(builder.finish()), DataType::Utf8View)
            }
        };
        let meta = HashMap::from([(LABEL_METADATA_KEY.to_owned(), label.clone())]);
        fields.push(Field::new(*name, data_type, false).with_metadata(meta));
        arrays.push(array);
    }
    finish_batch(fields, arrays, tuples.len(), label)
}
