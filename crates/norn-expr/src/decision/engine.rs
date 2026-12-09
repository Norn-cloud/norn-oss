//! The JDM graph engine: runs an admitted decision graph on the shared
//! expression VM, with strict errors, one operation meter shared by the whole
//! sub-decision closure, and the host contracts at every sub-decision
//! boundary.
//!
//! Graph orchestration (walk order, switch pruning, data merging, transform
//! attributes and table hit policies) follows the JDM graph semantics the
//! rules were authored against. Every node is synchronous; nothing here reads
//! a clock, does IO, or names a `zen-*` type outside this crate.

mod nodes;
mod walker;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use zen_expression::meter::{BudgetExhausted, Meter, cost};
use zen_expression::temporal::TzdbLookup;
use zen_expression::{Isolate, OpcodeCache, Variable};

use super::evaluate::MatchedRow;
use super::step::StepContracts;
use walker::{GraphWalker, NodeData, Topology};

/// One graph node.
#[derive(Debug)]
pub(crate) struct Node {
    pub(crate) id: Arc<str>,
    pub(crate) name: Arc<str>,
    pub(crate) kind: NodeKind,
}

/// The admitted node kinds.
#[derive(Debug)]
pub(crate) enum NodeKind {
    Input,
    Output,
    Expression {
        assignments: Vec<Assignment>,
        transform: Transform,
    },
    Table(Box<Table>),
    Switch {
        collect: bool,
        statements: Vec<Statement>,
    },
    Decision {
        key: Arc<str>,
        transform: Transform,
    },
}

/// One expression-node assignment.
#[derive(Debug)]
pub(crate) struct Assignment {
    pub(crate) key: Arc<str>,
    pub(crate) value: Arc<str>,
}

/// One switch statement; an empty condition always holds.
#[derive(Debug)]
pub(crate) struct Statement {
    pub(crate) id: Arc<str>,
    pub(crate) condition: Arc<str>,
}

/// Whether a node evaluates its selected input once or iterates over array items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ExecutionMode {
    #[default]
    Single,
    Looped,
}

/// Where a node reads its input from and writes its output to.
#[derive(Debug, Default)]
pub(crate) struct Transform {
    pub(crate) input_field: Option<Arc<str>>,
    pub(crate) output_path: Option<Arc<str>>,
    pub(crate) execution: ExecutionMode,
    pub(crate) pass_through: bool,
}

/// A decision table. `unique` runs as `first` (admission proves rows disjoint).
#[derive(Debug)]
pub(crate) struct Table {
    pub(crate) rules: Vec<BTreeMap<Arc<str>, Arc<str>>>,
    pub(crate) inputs: Vec<TableInput>,
    pub(crate) outputs: Vec<TableOutput>,
    pub(crate) collect: bool,
    pub(crate) transform: Transform,
}

/// A table input column: a unary test over `field`, or a full expression.
#[derive(Debug)]
pub(crate) struct TableInput {
    pub(crate) id: Arc<str>,
    pub(crate) field: Option<Arc<str>>,
}

/// A table output column writing `path` (`collect` for a `path[]` column).
#[derive(Debug)]
pub(crate) struct TableOutput {
    pub(crate) id: Arc<str>,
    pub(crate) path: Arc<str>,
    pub(crate) collect: bool,
}

impl TableOutput {
    pub(crate) fn new(id: &str, field: &str) -> Self {
        let field = field.trim();
        let (path, collect) = field
            .strip_suffix("[]")
            .map_or((field, false), |base| (base.trim_end(), true));
        Self {
            id: Arc::from(id),
            path: Arc::from(path),
            collect,
        }
    }
}

/// A directed edge; `handle` names the switch statement that keeps it.
#[derive(Debug)]
pub(crate) struct Edge {
    pub(crate) source: Arc<str>,
    pub(crate) target: Arc<str>,
    pub(crate) handle: Option<Arc<str>>,
}

/// An admitted graph and the bytecode of its literal expression sources.
pub(crate) struct Graph {
    nodes: Vec<Arc<Node>>,
    edges: Vec<Edge>,
    cache: Arc<OpcodeCache>,
}

impl fmt::Debug for Graph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Graph")
            .field("nodes", &self.nodes)
            .field("edges", &self.edges)
            .finish_non_exhaustive()
    }
}

impl Graph {
    /// Builds a graph and precompiles every expression source it holds. A
    /// source that does not compile is left to fail at evaluation.
    pub(crate) fn new(nodes: Vec<Node>, edges: Vec<Edge>) -> Self {
        let mut cache = OpcodeCache::default();
        let mut isolate = Isolate::new();
        for node in &nodes {
            let mut compile = |source: &Arc<str>, unary: bool| {
                let map = if unary {
                    &mut cache.unary
                } else {
                    &mut cache.standard
                };
                if map.contains_key(source) {
                    return;
                }
                let bytecode = if unary {
                    isolate
                        .compile_unary(source)
                        .ok()
                        .map(|compiled| Arc::clone(compiled.bytecode()))
                } else {
                    isolate
                        .compile_standard(source)
                        .ok()
                        .map(|compiled| Arc::clone(compiled.bytecode()))
                };
                if let Some(bytecode) = bytecode {
                    map.insert(Arc::clone(source), bytecode);
                }
            };
            match &node.kind {
                NodeKind::Expression { assignments, .. } => assignments
                    .iter()
                    .filter(|a| !a.key.is_empty() && !a.value.is_empty())
                    .for_each(|a| compile(&a.value, false)),
                NodeKind::Table(table) => {
                    for rule in &table.rules {
                        for input in &table.inputs {
                            if let Some(cell) = rule.get(&input.id) {
                                compile(cell, input.field.is_some());
                            }
                        }
                        for output in &table.outputs {
                            if let Some(cell) = rule.get(&output.id) {
                                compile(cell, false);
                            }
                        }
                    }
                }
                NodeKind::Input
                | NodeKind::Output
                | NodeKind::Switch { .. }
                | NodeKind::Decision { .. } => {}
            }
        }
        Self {
            nodes: nodes.into_iter().map(Arc::new).collect(),
            edges,
            cache: Arc::new(cache),
        }
    }
}

/// One host-checked expression binding: the source the shared VM runs in
/// place of the authored one, and whether it runs in exact arithmetic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpressionContract {
    pub(crate) source: String,
    pub(crate) exact: bool,
}

/// Sub-decision graphs by `decisionNode` key.
pub(crate) type Loader = BTreeMap<String, Arc<Graph>>;

/// An admitted root graph with its sub-decision closure and host contracts.
#[derive(Clone, Debug)]
pub(crate) struct Decision {
    graph: Arc<Graph>,
    loader: Arc<Loader>,
    contracts: Arc<StepContracts>,
}

impl Decision {
    pub(crate) const fn new(
        graph: Arc<Graph>,
        loader: Arc<Loader>,
        contracts: Arc<StepContracts>,
    ) -> Self {
        Self {
            graph,
            loader,
            contracts,
        }
    }

    /// Evaluates the graph once on `context` under `meter`, sub-decisions at
    /// most `max_depth` deep, pushing matched table rows to `rows` if given.
    pub(crate) fn evaluate(
        &self,
        context: &Variable,
        meter: Meter,
        max_depth: u8,
        tzdb: Option<Arc<dyn TzdbLookup>>,
        rows: Option<Rc<RefCell<Vec<MatchedRow>>>>,
    ) -> Result<Variable, Box<EvaluationError>> {
        let extensions = Extensions {
            loader: Arc::clone(&self.loader),
            contracts: Arc::clone(&self.contracts),
            cache: Arc::clone(&self.graph.cache),
            meter,
            tzdb,
            rows,
        };
        DecisionGraph::try_new(&self.graph, extensions, 0, max_depth)?.evaluate(context)
    }
}

/// What every node of one evaluation shares.
#[derive(Clone)]
pub(crate) struct Extensions {
    loader: Arc<Loader>,
    contracts: Arc<StepContracts>,
    cache: Arc<OpcodeCache>,
    meter: Meter,
    tzdb: Option<Arc<dyn TzdbLookup>>,
    rows: Option<Rc<RefCell<Vec<MatchedRow>>>>,
}

impl Extensions {
    fn isolate(&self, input: &Variable, nodes: &Variable) -> Isolate {
        let mut isolate =
            Isolate::with_environment(input.clone()).with_cache(Some(Arc::clone(&self.cache)));
        isolate.set_local(Variable::nodes_key(), nodes.clone());
        isolate.set_meter(Some(self.meter.clone()));
        isolate.set_tzdb(self.tzdb.clone());
        isolate
    }
}

/// Where a [`StrictEvaluationError`] was raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StrictErrorSite {
    DecisionTableInput,
    DecisionTableOutput,
    SwitchCondition,
}

impl fmt::Display for StrictErrorSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DecisionTableInput => "decision table input",
            Self::DecisionTableOutput => "decision table output",
            Self::SwitchCondition => "switch condition",
        })
    }
}

/// A table cell or switch condition that failed to evaluate, or a predicate
/// that is not a boolean: never a silent non-match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StrictEvaluationError {
    pub(crate) site: StrictErrorSite,
    pub(crate) id: Arc<str>,
    pub(crate) expression: Arc<str>,
    pub(crate) message: String,
}

impl StrictEvaluationError {
    fn new(site: StrictErrorSite, id: &str, expression: &str, message: String) -> Self {
        Self {
            site,
            id: Arc::from(id),
            expression: Arc::from(expression),
            message,
        }
    }
}

impl fmt::Display for StrictEvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} `{}` ({}) failed: {}",
            self.site, self.expression, self.id, self.message
        )
    }
}

impl StdError for StrictEvaluationError {}

/// Why a graph is not runnable.
#[derive(Debug)]
pub(crate) enum ValidationError {
    InputCount(usize),
    Cyclic,
    MissingNode,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputCount(count) => write!(f, "Invalid input node count: {count}"),
            Self::Cyclic => f.write_str("Cyclic graph detected"),
            Self::MissingNode => f.write_str("Missing node"),
        }
    }
}

impl StdError for ValidationError {}

/// Why an evaluation stopped. A node's error keeps its cause as `source`, so
/// a strict error is found anywhere in a sub-decision chain.
#[derive(Debug)]
pub(crate) enum EvaluationError {
    Node {
        node_id: Arc<str>,
        source: Box<dyn StdError>,
    },
    DepthLimitExceeded,
    InvalidGraph(ValidationError),
    BudgetExhausted(BudgetExhausted),
}

impl fmt::Display for EvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node { source, .. } => write!(f, "{source}"),
            Self::DepthLimitExceeded => f.write_str("Depth limit exceeded"),
            Self::InvalidGraph(_) => f.write_str("Invalid graph"),
            Self::BudgetExhausted(exhausted) => write!(f, "{exhausted}"),
        }
    }
}

impl StdError for EvaluationError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Node { source, .. } => Some(source.as_ref()),
            Self::InvalidGraph(error) => Some(error),
            Self::DepthLimitExceeded | Self::BudgetExhausted(_) => None,
        }
    }
}

impl From<ValidationError> for Box<EvaluationError> {
    fn from(error: ValidationError) -> Self {
        Box::new(EvaluationError::InvalidGraph(error))
    }
}

/// One graph run: the walk mutates `graph` (switch pruning); `initial` is
/// restored between the iterations of a looped sub-decision.
pub(crate) struct DecisionGraph {
    initial: Topology,
    graph: Topology,
    extensions: Extensions,
    iteration: u8,
    max_depth: u8,
    parent_nodes: Option<Variable>,
}

impl DecisionGraph {
    fn try_new(
        content: &Graph,
        extensions: Extensions,
        iteration: u8,
        max_depth: u8,
    ) -> Result<Self, ValidationError> {
        let graph = Topology::build(&content.nodes, &content.edges)?;
        Ok(Self {
            initial: graph.clone(),
            graph,
            extensions,
            iteration,
            max_depth,
            parent_nodes: None,
        })
    }

    fn reset_graph(&mut self) {
        self.graph = self.initial.clone();
    }

    fn validate(&self) -> Result<(), ValidationError> {
        let inputs = self
            .graph
            .node_indices()
            .filter(|&index| {
                self.graph
                    .node(index)
                    .is_some_and(|node| matches!(node.kind, NodeKind::Input))
            })
            .count();
        if inputs != 1 {
            return Err(ValidationError::InputCount(inputs));
        }
        if self.graph.is_cyclic() {
            return Err(ValidationError::Cyclic);
        }
        Ok(())
    }

    fn evaluate(&mut self, context: &Variable) -> Result<Variable, Box<EvaluationError>> {
        self.validate()?;
        if self.iteration >= self.max_depth {
            return Err(Box::new(EvaluationError::DepthLimitExceeded));
        }
        let meter = self.extensions.meter.clone();
        let mut walker = GraphWalker::new(&self.graph, meter.clone(), self.extensions.tzdb.clone());
        let exhausted = |meter: &Meter| meter.exhausted().map(EvaluationError::BudgetExhausted);
        while let Some(index) = walker.next(&mut self.graph) {
            if walker.has_data(index) {
                continue;
            }
            meter
                .charge(cost::NODE_VISIT)
                .map_err(EvaluationError::BudgetExhausted)?;
            let Some(node) = self.graph.node(index).map(Arc::clone) else {
                break;
            };
            let input = walker.incoming_node_data(&self.graph, index);
            let nodes = walker.nodes_context();
            let ctx = nodes::Ctx {
                node: &node,
                nodes,
                extensions: &self.extensions,
                iteration: self.iteration,
                max_depth: self.max_depth,
            };
            let execution = match &node.kind {
                NodeKind::Input => Ok(context.clone()),
                NodeKind::Output | NodeKind::Switch { .. } => Ok(input),
                NodeKind::Expression {
                    assignments,
                    transform,
                } => nodes::run_transform(&ctx, &input, transform, &mut |selected, _| {
                    nodes::expression(&ctx, &selected, assignments)
                }),
                NodeKind::Table(table) => {
                    nodes::run_transform(&ctx, &input, &table.transform, &mut |selected, _| {
                        nodes::table(&ctx, &selected, table)
                    })
                }
                NodeKind::Decision { key, transform } => {
                    let mut graph = None;
                    nodes::run_transform(&ctx, &input, transform, &mut |selected, has_more| {
                        let result = nodes::sub_decision(&ctx, selected, key, &mut graph);
                        if has_more && let Some(graph) = graph.as_mut() {
                            graph.reset_graph();
                        }
                        result
                    })
                }
            };
            if let Some(error) = exhausted(&meter) {
                return Err(Box::new(error));
            }
            let output = execution.map_err(|error| {
                Box::new(EvaluationError::Node {
                    node_id: error.node_id,
                    source: error.source,
                })
            })?;
            let nodes_view = match (&node.kind, &self.parent_nodes) {
                (NodeKind::Input, Some(parent_nodes)) => {
                    let view = output.depth_clone(1);
                    view.dot_insert(Variable::nodes_key().as_ref(), parent_nodes.clone());
                    Some(view)
                }
                _ => None,
            };
            walker.set_node_data(
                index,
                NodeData {
                    name: Arc::clone(&node.name),
                    data: output,
                    nodes_view,
                },
            );
            if matches!(node.kind, NodeKind::Output) {
                break;
            }
        }
        if let Some(error) = exhausted(&meter) {
            return Err(Box::new(error));
        }
        if let Some((index, error)) = walker.take_error() {
            return Err(Box::new(EvaluationError::Node {
                node_id: self
                    .graph
                    .node(index)
                    .map_or_else(|| Arc::from(""), |node| Arc::clone(&node.id)),
                source: Box::new(error),
            }));
        }
        let result = walker.ending_variables(&self.graph);
        if self.iteration == 0 {
            clean(&result, &mut BTreeSet::new());
        }
        Ok(result)
    }
}

/// Removes the reserved `$nodes` member from every object reachable from a
/// root result, visiting each shared container once.
fn clean(value: &Variable, visited: &mut BTreeSet<usize>) {
    match value {
        Variable::Array(items) => {
            if !visited.insert(Rc::as_ptr(items).addr()) {
                return;
            }
            for item in items.borrow().iter() {
                clean(item, visited);
            }
        }
        Variable::Object(members) => {
            if !visited.insert(Rc::as_ptr(members).addr()) {
                return;
            }
            let mut members = members.borrow_mut();
            members.remove_str("$nodes");
            for (_, item) in members.iter() {
                clean(item, visited);
            }
        }
        Variable::Null
        | Variable::Bool(_)
        | Variable::Number(_)
        | Variable::String(_)
        | Variable::Dynamic(_) => {}
    }
}
