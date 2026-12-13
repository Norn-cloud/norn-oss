//! The JDM graph engine: runs an admitted decision graph on [`norn_core`],
//! with strict errors, one shared fuel meter across the whole sub-decision and
//! ordered-fold closure, and the host contracts at every sub-decision boundary.
//!
//! Graph orchestration (walk order, switch pruning, data merging, transform
//! attributes and table hit policies) follows the JDM graph semantics the
//! rules were authored against. Every node is synchronous; nothing here reads
//! a clock or performs IO.

mod nodes;
mod walker;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use norn_core::AdmittedCore;

use crate::Value;
use crate::temporal::TzdbBundle;

use super::core_eval::{
    BudgetExhausted, DecisionMeter, FieldPath, NODE_VISIT_COST, clean_nodes_member, dot_insert,
};
use super::evaluate::MatchedRow;
use super::step::StepContracts;
use walker::{GraphWalker, NodeData, Topology};

/// An admitted typed Core program bundled with its canonical digest label.
#[derive(Clone, Debug)]
pub(crate) struct CompiledProgram {
    pub(crate) core: Arc<AdmittedCore>,
    pub(crate) digest: Arc<str>,
}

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
    pub(crate) program: CompiledProgram,
}

/// One switch statement; a default statement always holds.
#[derive(Debug)]
pub(crate) struct Statement {
    pub(crate) id: Arc<str>,
    pub(crate) is_default: bool,
    pub(crate) condition: CompiledProgram,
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
    pub(crate) input_field: Option<FieldPath>,
    pub(crate) output_path: Option<Arc<str>>,
    pub(crate) execution: ExecutionMode,
    pub(crate) pass_through: bool,
}

/// One row of an admitted decision table: stable `_id` and present cells.
/// An absent input cell is a wildcard; an absent output cell emits nothing.
#[derive(Debug)]
pub(crate) struct TableRow {
    pub(crate) id: Arc<str>,
    pub(crate) cells: BTreeMap<Arc<str>, CompiledProgram>,
}

/// A decision table. `unique` runs as `first` (admission proves rows disjoint).
#[derive(Debug)]
pub(crate) struct Table {
    pub(crate) rules: Vec<TableRow>,
    pub(crate) inputs: Vec<TableInput>,
    pub(crate) outputs: Vec<TableOutput>,
    pub(crate) collect: bool,
    pub(crate) transform: Transform,
}

/// A table input column: a unary predicate over strict path `field` (subject
/// bound exclusively to `Op::Param` index 0 named `"$"`), or a full predicate.
#[derive(Debug)]
pub(crate) struct TableInput {
    pub(crate) id: Arc<str>,
    pub(crate) field: Option<FieldPath>,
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

/// An admitted graph whose executable slots hold admitted Core programs.
#[derive(Debug)]
pub(crate) struct Graph {
    nodes: Vec<Arc<Node>>,
    edges: Vec<Edge>,
}

impl Graph {
    pub(crate) fn new(nodes: Vec<Node>, edges: Vec<Edge>) -> Self {
        Self {
            nodes: nodes.into_iter().map(Arc::new).collect(),
            edges,
        }
    }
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

    /// Evaluates the graph once on `context` under `meter` and `tzdb`,
    /// sub-decisions at most `max_depth` deep, pushing matched table rows to
    /// `rows` if given.
    pub(crate) fn evaluate(
        &self,
        context: &Value,
        meter: DecisionMeter,
        max_depth: u8,
        rows: Option<Rc<RefCell<Vec<MatchedRow>>>>,
        tzdb: &TzdbBundle,
    ) -> Result<Value, Box<EvaluationError>> {
        let extensions = Extensions {
            loader: Arc::clone(&self.loader),
            contracts: Arc::clone(&self.contracts),
            meter,
            rows,
            tzdb: tzdb.clone(),
        };
        DecisionGraph::try_new(&self.graph, extensions, 0, max_depth)?.evaluate(context)
    }
}

/// What every node of one evaluation shares.
#[derive(Clone)]
pub(crate) struct Extensions {
    loader: Arc<Loader>,
    contracts: Arc<StepContracts>,
    meter: DecisionMeter,
    rows: Option<Rc<RefCell<Vec<MatchedRow>>>>,
    tzdb: TzdbBundle,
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
    pub(super) fn new(site: StrictErrorSite, id: &str, expression: &str, message: String) -> Self {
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
    parent_nodes: Option<Value>,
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

    fn evaluate(&mut self, context: &Value) -> Result<Value, Box<EvaluationError>> {
        self.validate()?;
        if self.iteration >= self.max_depth {
            return Err(Box::new(EvaluationError::DepthLimitExceeded));
        }
        let meter = self.extensions.meter.clone();
        let mut walker = GraphWalker::new(&self.graph, meter.clone(), self.extensions.tzdb.clone());
        let exhausted =
            |meter: &DecisionMeter| meter.exhausted().map(EvaluationError::BudgetExhausted);
        while let Some(index) = walker.next(&mut self.graph) {
            if walker.has_data(index) {
                continue;
            }
            meter
                .charge(NODE_VISIT_COST)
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
                    let mut view = output.clone();
                    dot_insert(&mut view, "$nodes", parent_nodes.clone());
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
        let mut result = walker.ending_variables(&self.graph);
        if self.iteration == 0 {
            clean_nodes_member(&mut result);
        }
        Ok(result)
    }
}
