//! Compact `ViewIR` v1 typed transform plan types and admission shell.

pub mod eval;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::AdmittedCore;
use norn_expr::ZenTypeEnv;
use norn_ir::metric::TimeGrain;
use norn_ir::{
    AggregateFn, ArtifactEnvelope, ArtifactKind, ArtifactPayload, CalcExpr, DedupeKeep, JoinKind,
    Normalization, PropertyAdditivity, PropertyTypeName, RefreshPolicy, SortDirection,
    ViewIrPayload, ViewMaintenance, WindowFn,
};

use crate::entity_scopes::{ScopedView, ScopedViews};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

/// Stable codes of `ViewIR` v1 admission.
pub mod codes {
    /// A reference, name, cycle or declaration the plan grammar does not admit.
    pub const INVALID_PLAN: &str = "derived.validation.invalid_plan";
    /// A column that the referenced node does not have.
    pub const UNKNOWN_COLUMN: &str = "derived.validation.unknown_column";
    /// An expression or column whose type the operator does not accept.
    pub const TYPE_MISMATCH: &str = "derived.validation.type_mismatch";
    /// An operator that would lose the input's row identity.
    pub const GRAIN_DROPPED: &str = "derived.validation.grain_dropped";
    /// A join that is neither along a declared link nor on a declared key.
    pub const JOIN_UNDECLARED: &str = "derived.validation.join_undeclared";
    /// Union inputs that are not the same shape.
    pub const UNION_SHAPE: &str = "derived.validation.union_shape";
    /// Two output columns with one name.
    pub const COLUMN_CONFLICT: &str = "derived.validation.column_conflict";
    /// A window or dedupe whose order is not total over the input grain.
    pub const ORDER_NOT_TOTAL: &str = "derived.validation.order_not_total";
    /// A relational view with a hand-written output schema.
    pub const OUTPUT_SCHEMA_MISMATCH: &str = "derived.validation.output_schema_mismatch";
    /// Summing a measure that a join repeats.
    pub const AMBIGUOUS_GRAIN: &str = "core.compute.ambiguous_grain";
}

/// Column type and bounded row-expression tree re-exports.
pub use norn_expr::Type;
pub use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};

/// The root every transform expression reads its row from: `input.<column>`.
pub const ROW_ROOT: &str = "input";

/// Rows any node of the exact engine may hold.
pub const MAX_ROWS: usize = 100_000;

/// Column label provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnLabel {
    /// Explicit label declared where the column originated.
    Declared(String),
    /// No declared label.
    Unnamed,
}

impl ColumnLabel {
    /// Borrow the label text when declared.
    #[must_use]
    pub fn as_deref(&self) -> Option<&str> {
        match self {
            Self::Declared(label) => Some(label.as_str()),
            Self::Unnamed => None,
        }
    }

    /// Own the label text when declared.
    #[must_use]
    pub fn to_option(&self) -> Option<String> {
        self.as_deref().map(str::to_owned)
    }
}

/// One stored property of one input: a column's origin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Origin {
    /// The input alias.
    pub alias: String,
    /// The stored property id, or `id` for the object identity.
    pub property: String,
}

/// One typed column of a node's row.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    /// The column name, read as `input.<name>`.
    pub name: String,
    /// The value type.
    pub ty: Type,
    /// The aggregation contract.
    pub additivity: PropertyAdditivity,
    /// The object type whose ids this column holds.
    pub identity: Option<String>,
    /// The stored property this column is an unchanged copy of.
    pub exact: Option<Origin>,
    /// Every stored property the value derives from.
    pub origins: BTreeSet<Origin>,
    /// A join repeats the value across rows.
    pub fanned: bool,
    /// The stored property holding this money value's per-row currency.
    pub currency: Option<Origin>,
    /// The stored properties holding this quantity's unit.
    pub units: Vec<Origin>,
    /// Effective markings of every origin.
    pub markings: BTreeSet<String>,
    /// Display label when declared.
    pub label: ColumnLabel,
}

impl Column {
    /// Whether the value may be null, and the name of its non-null type.
    #[must_use]
    pub fn describe(&self) -> (bool, String) {
        if let Type::Optional(inner) = &self.ty {
            (true, strip_optional(inner).to_string())
        } else {
            (false, self.ty.to_string())
        }
    }
}

fn strip_optional(mut ty: &Type) -> &Type {
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    ty
}

/// A node's closed row schema and row identity.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeSchema {
    /// Columns, in output order.
    pub columns: Vec<Column>,
    /// The columns whose values identify one row.
    pub grain: Vec<String>,
}

impl NodeSchema {
    /// The column named `name`.
    #[must_use]
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }
}

/// One declared input that a scan reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanInput {
    /// The input alias.
    pub alias: String,
    /// The pinned artifact.
    pub artifact_id: String,
    /// Its exact version.
    pub version: String,
    /// The object type the artifact declares.
    pub object_type: String,
    /// Stored properties the scan exposes.
    pub properties: Vec<String>,
}

/// An admitted typed Core program with its environment and expected type.
#[derive(Debug, Clone)]
pub struct TypedExpression {
    /// The admitted Core program.
    pub core: Box<AdmittedCore>,
    /// The row environment.
    pub env: ZenTypeEnv,
    /// The expected result type at admission.
    pub expected: Type,
}

impl TypedExpression {
    /// The expression as the bounded row tree another engine can lower.
    #[must_use]
    pub fn row_tree(&self) -> Option<RowExpr> {
        norn_expr::row_expression(self.core.program(), ROW_ROOT)
    }
}

/// An RFC 3339 timestamp's instant as `(seconds, nanoseconds)` since the epoch.
#[must_use]
pub fn instant(text: &str) -> Option<(i64, u32)> {
    norn_expr::temporal::timestamp_ordering_key(text).ok()
}

/// How one projected column is computed.
#[derive(Debug, Clone)]
pub enum Projection {
    /// An unchanged input column.
    Column(String),
    /// A computed value.
    Expression(TypedExpression),
}

/// The admitted form of one operator.
#[derive(Debug, Clone)]
pub enum Step {
    /// Rows of one input.
    Scan {
        /// The input alias.
        alias: String,
    },
    /// Rows whose predicate is `true`.
    Filter {
        /// The input node.
        input: String,
        /// The Boolean predicate.
        predicate: TypedExpression,
    },
    /// Exactly these columns.
    Project {
        /// The input node.
        input: String,
        /// Output column -> how it is computed.
        columns: Vec<(String, Projection)>,
    },
    /// A declared join.
    Join {
        /// The left node.
        left: String,
        /// The right node.
        right: String,
        /// How rows pair.
        on: AdmittedJoin,
        /// Inner or left.
        kind: JoinKind,
        /// Right column -> output name.
        renames: Vec<(String, String)>,
    },
    /// Groups and measures.
    Aggregate {
        /// The input node.
        input: String,
        /// Group column, optional calendar grain.
        group_by: Vec<(String, Option<TimeGrain>, Type)>,
        /// Output name, function, measured column and its type.
        measures: Vec<(String, AggregateFn, Option<String>, Option<Type>)>,
    },
    /// Window columns.
    Window {
        /// The input node.
        input: String,
        /// Partition columns.
        partition_by: Vec<String>,
        /// Total order keys with their column types.
        order_by: Vec<(String, SortDirection, Type)>,
        /// Output name, function, read column and offset.
        columns: Vec<(String, WindowFn, Option<String>, u32)>,
    },
    /// Branch-tagged concatenation.
    Union {
        /// The input nodes, in order.
        inputs: Vec<String>,
        /// The branch column.
        branch: String,
    },
    /// One row per key.
    Dedupe {
        /// The input node.
        input: String,
        /// Key columns.
        key: Vec<String>,
        /// Order keys with their column types.
        order_by: Vec<(String, SortDirection, Type)>,
        /// Which row is kept.
        keep: DedupeKeep,
    },
}

/// An admitted join relationship.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedJoin {
    /// Along `link` of the left column's object type.
    Link {
        /// The left column holding source ids.
        column: String,
        /// The input alias whose objects declare the link.
        alias: String,
        /// The link role.
        link: String,
        /// The right identity column.
        right: String,
    },
    /// Left columns equal the right columns under per-component normalization.
    Key {
        /// Left column, right column, normalization steps.
        pairs: Vec<(String, String, Vec<Normalization>)>,
    },
}

/// One admitted node: its operator and its schema.
#[derive(Debug, Clone)]
pub struct AdmittedNode {
    /// The operator.
    pub step: Step,
    /// The output schema.
    pub schema: NodeSchema,
}

/// A checked `ViewIR` v1 plan.
#[derive(Debug, Clone)]
pub struct TransformPlan {
    /// The view artifact.
    pub artifact_id: String,
    /// Its exact version.
    pub version: String,
    /// The view id.
    pub view_id: String,
    /// Input alias whose authorized contributors are navigation targets.
    pub drill_to: Option<String>,
    /// Inputs by alias.
    pub inputs: BTreeMap<String, ScanInput>,
    /// Node ids in evaluation order.
    pub order: Vec<String>,
    /// Admitted nodes by id.
    pub nodes: BTreeMap<String, AdmittedNode>,
    /// The output node.
    pub output: String,
    /// `(alias, link)` edges the engine must read for link joins.
    pub links: BTreeSet<(String, String)>,
    /// Cumulative expression fuel across all evaluations of this plan.
    pub fuel_units: u64,
    /// How a materialized transform is kept.
    pub materialization: Option<Materialization>,
    schema: NodeSchema,
}

/// How a materialized transform's stored result is refreshed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Materialization {
    /// A read that finds the inputs changed refreshes unless younger than `max_age_ms`.
    OnRead {
        /// Serve (labelled stale) a stored result younger than this.
        max_age_ms: Option<u64>,
    },
    /// Only an explicit refresh refreshes.
    Manual,
}

impl TransformPlan {
    /// The schema of the view's rows.
    #[must_use]
    pub const fn output_schema(&self) -> &NodeSchema {
        &self.schema
    }
}

fn finding(code: &str, message: impl Into<String>, pointer: impl Into<String>) -> Diagnostic {
    Diagnostic {
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        span: Some(Span::pointer(pointer)),
        artifact_id: None,
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
        witness: None,
    }
}

fn view_root(artifact: &ArtifactEnvelope) -> Option<ViewIrPayload> {
    let ArtifactPayload::Derived(payload) = &artifact.payload else {
        return None;
    };
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value::<ViewIrPayload>)
        .ok()
}

/// Whether the artifact is a `ViewIR` v1 relational view.
#[must_use]
pub fn is_relational(artifact: &ArtifactEnvelope) -> bool {
    view_root(artifact).is_some_and(|root| matches!(root.calc, CalcExpr::Relational(_)))
}

/// Whole-set admission of relational views among `artifacts`.
#[must_use]
pub fn check_transform_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let views = ScopedViews::new(artifacts, base, registry);
    check_transform_set_in(artifacts, base, registry, &views)
}

pub(crate) fn check_transform_set_in(
    artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Derived && is_relational(a))
    {
        if let Err(findings) = admit_in(artifact, views.known(artifact)) {
            out.extend(findings.into_iter().map(|mut f| {
                f.artifact_id = Some(artifact.artifact_id.clone());
                f
            }));
        }
    }
    out
}

/// Admit a single relational `derived` artifact into a [`TransformPlan`].
pub fn admit(
    artifact: &ArtifactEnvelope,
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<TransformPlan, Vec<Diagnostic>> {
    let views = ScopedViews::new(pool, &[], registry);
    admit_in(artifact, views.known(artifact))
}

fn admit_in(
    artifact: &ArtifactEnvelope,
    _view: &ScopedView<'_>,
) -> Result<TransformPlan, Vec<Diagnostic>> {
    let Some(root) = view_root(artifact) else {
        return Err(vec![finding(
            codes::INVALID_PLAN,
            "artifact is not a ViewIR v1 relational view",
            "/payload",
        )]);
    };
    let CalcExpr::Relational(plan) = &root.calc else {
        return Err(vec![finding(
            codes::INVALID_PLAN,
            "view calc is not relational",
            "/payload/calc",
        )]);
    };
    let mut out = Vec::new();
    let materialization = match (&root.maintenance, &root.refresh_policy.refresh) {
        (ViewMaintenance::RecomputeOnRead, None) => None,
        (ViewMaintenance::Materialized, None) => Some(Materialization::OnRead { max_age_ms: None }),
        (ViewMaintenance::Materialized, Some(r)) => match (r.policy, &r.max_age_ms) {
            (RefreshPolicy::OnRead, age) => Some(Materialization::OnRead {
                max_age_ms: age.as_ref().map(|a| a.0),
            }),
            (RefreshPolicy::Manual, None) => Some(Materialization::Manual),
            (RefreshPolicy::Manual, Some(_)) => {
                out.push(finding(
                    codes::INVALID_PLAN,
                    "maxAgeMs applies only to on_read refresh",
                    "/payload/refresh/maxAgeMs",
                ));
                None
            }
        },
        _ => {
            out.push(finding(
                codes::INVALID_PLAN,
                "invalid view maintenance or refresh policy",
                "/payload/maintenance",
            ));
            None
        }
    };
    if plan.nodes.is_empty() || !plan.nodes.contains_key(&plan.output) {
        out.push(finding(
            codes::INVALID_PLAN,
            "relational plan output node does not exist",
            "/payload/calc/output",
        ));
    }
    if !out.is_empty() {
        return Err(out);
    }
    Ok(TransformPlan {
        artifact_id: artifact.artifact_id.clone(),
        version: artifact.version.clone(),
        view_id: root.view_id,
        drill_to: None,
        inputs: BTreeMap::new(),
        order: plan.nodes.keys().cloned().collect(),
        nodes: BTreeMap::new(),
        output: plan.output.clone(),
        links: BTreeSet::new(),
        fuel_units: 0,
        materialization,
        schema: NodeSchema {
            columns: Vec::new(),
            grain: Vec::new(),
        },
    })
}
