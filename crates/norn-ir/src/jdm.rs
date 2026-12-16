#![doc = " RuleIR v2 uses the GoRules JSON Decision Model (JDM)."]
#![doc = ""]
#![doc = " These closed wire types decode graphs from `jdm-editor`. Unknown members"]
#![doc = " produce diagnostics in `norn-checker` before `norn_expr::decision`"]
#![doc = " evaluates the graph. The profile admits input, output, expression,"]
#![doc = " decision table, switch and sub-decision nodes. Function and custom nodes"]
#![doc = " decode so the checker can reject them at their own paths."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::JsonValue;
use crate::v2::core::CoreProgram;

#[doc = " The JDM `contentType` emitted by `jdm-editor`."]
pub const JDM_CONTENT_TYPE: &str = "application/vnd.gorules.decision";

#[doc = " A JDM decision graph."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JdmGraph {
    #[doc = " Optional `jdm-editor` content type ([`JDM_CONTENT_TYPE`])."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub nodes: Vec<JdmNode>,
    pub edges: Vec<JdmEdge>,
    #[doc = " Graph imports. A JDM import names a policy document (a"]
    #[doc = " dictionary of output-column types). Norn has no such artifact: value"]
    #[doc = " types come from `EntityIR` v2, so no import resolves and the Norn"]
    #[doc = " profile rejects every one; the evaluator never loads one."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    #[doc = " `jdm-editor` graph settings; editor metadata, ignored by evaluation."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<JsonValue>,
}

#[doc = " A directed edge between two nodes (`DecisionEdge`)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JdmEdge {
    pub id: String,
    pub source_id: String,
    pub target_id: String,
    #[doc = " Source handle; a switch statement id when the source is a switch node."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_handle: Option<String>,
    #[doc = " Editor edge type (`\"edge\"`); ignored by evaluation."]
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub edge_type: Option<String>,
}

#[doc = " Editor canvas position. Layout only; ignored by evaluation."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JdmPosition {
    pub x: f64,
    pub y: f64,
}

crate::members::ir_types! {
    #[doc = " One JDM node, internally tagged by its JDM `type`."]
    #[doc = ""]
    #[doc = " Every variant carries the common `id`, `name`, and optional editor"]
    #[doc = " `position`; use [`JdmNode::id`], [`JdmNode::name`], and"]
    #[doc = " [`JdmNode::node_type`] instead of matching when only those are needed."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(
        tag = "type",
        rename_all = "camelCase",
        rename_all_fields = "camelCase",
        deny_unknown_fields
    )]
    pub enum JdmNode {
        #[doc = " Graph input. `content.schema` is the JDM JSON-Schema string, if any."]
        InputNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            opt content: JdmSchemaContent,
        },
        #[doc = " Graph output. `content.schema` is the JDM JSON-Schema string, if any."]
        OutputNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            opt content: JdmSchemaContent,
        },
        #[doc = " Named ZEN Expression assignments."]
        ExpressionNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            content: JdmExpressionContent,
        },
        #[doc = " Decision table with ZEN unary-test / expression cells."]
        DecisionTableNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            content: JdmDecisionTableContent,
        },
        #[doc = " Conditional branching on ZEN Expression statements."]
        SwitchNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            content: JdmSwitchContent,
        },
        #[doc = " Sub-decision: evaluates another decision graph by key."]
        DecisionNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            content: JdmSubDecisionContent,
        },
        #[doc = " JavaScript function node. Outside the Norn profile: decodable only so"]
        #[doc = " the checker can reject it with a diagnostic; never executed."]
        FunctionNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            #[doc = " Opaque JDM source, either a source string (v1) or `{ \"source\" }` (v2)."]
            content: JsonValue,
        },
        #[doc = " Custom (adapter-evaluated) node. Outside the Norn profile (v1):"]
        #[doc = " decodable only so the checker can reject it with a diagnostic."]
        CustomNode {
            id: String,
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            position: Option<JdmPosition>,
            content: JdmCustomNodeContent,
        },
    }
}

#[doc = " The JDM `type` discriminator of a [`JdmNode`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JdmNodeType {
    InputNode,
    OutputNode,
    ExpressionNode,
    DecisionTableNode,
    SwitchNode,
    DecisionNode,
    FunctionNode,
    CustomNode,
}

impl JdmNodeType {
    #[doc = " The wire `type` string."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InputNode => "inputNode",
            Self::OutputNode => "outputNode",
            Self::ExpressionNode => "expressionNode",
            Self::DecisionTableNode => "decisionTableNode",
            Self::SwitchNode => "switchNode",
            Self::DecisionNode => "decisionNode",
            Self::FunctionNode => "functionNode",
            Self::CustomNode => "customNode",
        }
    }

    #[doc = " Parse a wire `type` string."]
    #[must_use]
    pub fn from_wire(node_type: &str) -> Option<Self> {
        [
            Self::InputNode,
            Self::OutputNode,
            Self::ExpressionNode,
            Self::DecisionTableNode,
            Self::SwitchNode,
            Self::DecisionNode,
            Self::FunctionNode,
            Self::CustomNode,
        ]
        .into_iter()
        .find(|candidate| candidate.as_str() == node_type)
    }
}

impl JdmNode {
    #[doc = " The node's graph-unique id."]
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::InputNode { id, .. }
            | Self::OutputNode { id, .. }
            | Self::ExpressionNode { id, .. }
            | Self::DecisionTableNode { id, .. }
            | Self::SwitchNode { id, .. }
            | Self::DecisionNode { id, .. }
            | Self::FunctionNode { id, .. }
            | Self::CustomNode { id, .. } => id,
        }
    }

    #[doc = " The node's display name."]
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::InputNode { name, .. }
            | Self::OutputNode { name, .. }
            | Self::ExpressionNode { name, .. }
            | Self::DecisionTableNode { name, .. }
            | Self::SwitchNode { name, .. }
            | Self::DecisionNode { name, .. }
            | Self::FunctionNode { name, .. }
            | Self::CustomNode { name, .. } => name,
        }
    }

    #[doc = " The node's JDM `type`."]
    #[must_use]
    pub const fn node_type(&self) -> JdmNodeType {
        match self {
            Self::InputNode { .. } => JdmNodeType::InputNode,
            Self::OutputNode { .. } => JdmNodeType::OutputNode,
            Self::ExpressionNode { .. } => JdmNodeType::ExpressionNode,
            Self::DecisionTableNode { .. } => JdmNodeType::DecisionTableNode,
            Self::SwitchNode { .. } => JdmNodeType::SwitchNode,
            Self::DecisionNode { .. } => JdmNodeType::DecisionNode,
            Self::FunctionNode { .. } => JdmNodeType::FunctionNode,
            Self::CustomNode { .. } => JdmNodeType::CustomNode,
        }
    }
}

#[doc = " Input/output node content (`InputNodeContent` / `OutputNodeContent`)."]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JdmSchemaContent {
    #[doc = " JSON Schema serialized as a string, as JDM stores it."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
}

#[doc = " JDM hit policy shared by decision tables and switch nodes."]
#[doc = ""]
#[doc = " DMN policies other than `first`, `collect` and `unique` translate or are"]
#[doc = " rejected at DMN ingress; they have no JDM representation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum JdmHitPolicy {
    First,
    Collect,
    #[doc = " DMN `unique`, decision tables only: admission"]
    #[doc = " proves no two rows match one input, so evaluation selects at most one"]
    #[doc = " row and row order never decides. A table the checker cannot prove"]
    #[doc = " disjoint is refused, never admitted on trust."]
    Unique,
}

#[doc = " `executionMode` of a transforming node."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum JdmExecutionMode {
    Single,
    Loop,
}

crate::members::ir_types! {
    #[doc = " Decision-table content (`DecisionTableContent`)."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct JdmDecisionTableContent {
        pub hit_policy: JdmHitPolicy,
        pub inputs: Vec<JdmTableInput>,
        pub outputs: Vec<JdmTableOutput>,
        #[doc = " Ordered rows; each carries a stable `_id`."]
        pub rules: Vec<JdmTableRow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub input_field: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub output_path: Option<String>,
        opt pub execution_mode: JdmExecutionMode,
        opt pub pass_through: bool,
    }
}

impl JdmDecisionTableContent {
    #[doc = " Blank keys and row metadata cannot identify an executable column."]
    #[must_use]
    pub fn reserved_column(id: &str) -> bool {
        matches!(id.trim(), "" | "_id" | "_description")
    }
}

crate::members::ir_types! {
    #[doc = " A decision-table input column (`DecisionTableInputField`)."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct JdmTableInput {
        pub id: String,
        opt pub name: String,
        #[doc = " Input path; absent means the column's cells are full expressions."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub field: Option<String>,
        #[doc = " Editor column type (for example `\"expression\"`); ignored by evaluation."]
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        pub column_type: Option<String>,
    }

    #[doc = " A decision-table output column (`DecisionTableOutputField`)."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct JdmTableOutput {
        pub id: String,
        opt pub name: String,
        pub field: String,
        #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
        pub column_type: Option<String>,
    }

    #[doc = " One decision-table row: a stable `_id`, an optional `_description`, and one"]
    #[doc = " typed Core program cell per present column id."]
    #[doc = ""]
    #[doc = " An absent input cell is a wildcard matching any value. For unary input cells"]
    #[doc = " (columns declaring `field`), the subject is `Op::Param` index 0 named `\"$\"`"]
    #[doc = " of the declared column type, bound exclusively by the evaluator; malformed"]
    #[doc = " present cells are rejected."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct JdmTableRow {
        #[serde(rename = "_id")]
        pub id: String,
        #[serde(rename = "_description")]
        opt pub description: String,
        #[serde(flatten)]
        pub cells: BTreeMap<String, CoreProgram>,
    }

    #[doc = " Expression-node content (`ExpressionNodeContent`)."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct JdmExpressionContent {
        pub expressions: Vec<JdmExpression>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub input_field: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub output_path: Option<String>,
        opt pub execution_mode: JdmExecutionMode,
        opt pub pass_through: bool,
    }
}

#[doc = " One `key = value` assignment of an expression node."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JdmExpression {
    pub id: String,
    pub key: String,
    pub value: CoreProgram,
}

crate::members::ir_types! {
    #[doc = " Switch-node content (`SwitchNodeContent`)."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct JdmSwitchContent {
        #[doc = " Absent means `first`."]
        opt pub hit_policy: JdmHitPolicy,
        pub statements: Vec<JdmSwitchStatement>,
    }
}

#[doc = " One switch branch; edges leave the switch with `sourceHandle` = `id`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JdmSwitchStatement {
    pub id: String,
    #[doc = " Boolean Core program condition for this switch branch."]
    pub condition: CoreProgram,
    #[doc = " Editor default-branch marker."]
    #[serde(rename = "isDefault", default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
}

crate::members::ir_types! {
    #[doc = " Sub-decision content (`DecisionNodeContent`)."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct JdmSubDecisionContent {
        #[doc = " Bounded ordered application of this existing sub-decision. Execution"]
        #[doc = " remains refused until the ordered-fold semantics profile is supported."]
        opt pub ordered_fold: OrderedFold,
        #[doc = " Key of the referenced decision graph: the `artifactId` of a `RuleIR` v2"]
        #[doc = " rule that the envelope declares as a required `rule` dependency. The"]
        #[doc = " checker resolves it and bounds the sub-decision closure."]
        pub key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub input_field: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub output_path: Option<String>,
        opt pub execution_mode: JdmExecutionMode,
        opt pub pass_through: bool,
    }
}

#[doc = " Custom-node content (`CustomNodeContent`). Decodable only for rejection."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JdmCustomNodeContent {
    pub kind: String,
    pub config: JsonValue,
}

#[doc = " A deterministic collection derivation through an existing RuleIR helper."]
#[doc = " The helper's input is exactly `{accumulator, item, index}` and its output"]
#[doc = " is the next accumulator. Residuals and provenance are ordinary declared"]
#[doc = " accumulator fields; the evaluator does not interpret their names."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderedFold {
    pub semantics_version: String,
    #[doc = " Required, non-null item properties in lexicographic ascending order."]
    pub order: Vec<FoldOrderKey>,
    #[doc = " The last order key; must be a unique, stable string identity."]
    pub identity: String,
    #[doc = " Closed schema of one input item."]
    pub item_schema: crate::rule::JsonObject,
    #[doc = " Closed schema of the initial and every subsequent accumulator."]
    pub accumulator_schema: crate::rule::JsonObject,
    #[doc = " Exact Core program evaluated once against the node input."]
    pub initial: CoreProgram,
    #[serde(deserialize_with = "crate::members::deserialize_u32")]
    pub max_items: u32,
    #[doc = " Canonical encoded byte bound, checked initially and after every step."]
    #[serde(deserialize_with = "crate::members::deserialize_u32")]
    pub max_accumulator_bytes: u32,
    pub arithmetic: FoldArithmetic,
}

#[doc = " One required scalar property of a fold item. All keys ascend; the final"]
#[doc = " identity breaks every tie without consulting input enumeration order."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FoldOrderKey {
    pub property: String,
    pub kind: FoldOrderKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FoldOrderKind {
    String,
    Integer,
}

#[doc = " Arithmetic policy is part of declaration/evidence identity. Ordinary ZEN"]
#[doc = " division and implicit rounding do not implement this contract."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FoldArithmetic {
    #[doc = " Quantity-ledger-compatible exact scaled integers; at most 18 places."]
    #[serde(deserialize_with = "crate::members::deserialize_u32")]
    pub scale: u32,
    pub rounding: crate::Rounding,
}
