//! Tier-2 relational views: a read-only query over the rows of one object
//! type, whose row predicate and computed columns are core programs.
//!
//! A view filters rows of [`ViewIrV2::from`] by a boolean [`RulePayloadV3`],
//! optionally groups them by stored properties, and selects stored fields,
//! computed core programs or exact aggregates. Ordering names output columns,
//! and every read is bounded by [`ViewIrV2::max_limit`]. Nothing here admits
//! or evaluates a view: `norn-checker` admits its programs and checks the
//! information flow of every column it reads, and `norn-olap-datafusion`
//! executes it over clearance-filtered Arrow batches.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::core::RulePayloadV3;
use super::ty::CoreType;
use crate::entity_v2::link::LinkId;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};

/// A canonical Tier-2 view over one object type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewIrV2 {
    /// `namespace.view_name`.
    pub view_id: String,
    /// The object type whose rows the view reads.
    pub from: ObjectTypeName,
    /// Every declared link chain a column or the filter reads through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joins: Vec<DeclaredLinkJoin>,
    /// The boolean row predicate; every row is kept when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<RulePayloadV3>,
    /// Stored properties of `from` that partition the kept rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_by: Vec<PropertyId>,
    /// Output columns in order.
    pub select: Vec<ViewColumn>,
    /// Output ordering, by output column.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order_by: Vec<OrderSpec>,
    /// Rows returned when the caller names no limit.
    pub default_limit: u32,
    /// The most rows a caller may ask for.
    pub max_limit: u32,
    /// The access policy whose reveal grants cover the view's outputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
}

/// A declared link chain from the view's row to `target`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredLinkJoin {
    pub hops: Vec<LinkId>,
    pub target: ObjectTypeName,
}

/// A stored property reached from the view's row through zero or more links.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewPath {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<LinkId>,
    pub property: PropertyId,
}

/// One named, typed output column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewColumn {
    pub name: String,
    pub ty: CoreType,
    pub value: ViewValue,
}

/// What an output column holds, tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ViewValue {
    /// A stored property of the row or of a linked row.
    Field { path: ViewPath },
    /// A core program over the row.
    Computed { rule: Box<RulePayloadV3> },
    /// An exact aggregate over each group's rows.
    Aggregate {
        fun: AggFn,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<ViewPath>,
    },
}

/// An exact aggregate: `count` takes no column, the others one stored column.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum AggFn {
    Count,
    Sum,
    Min,
    Max,
}

/// One ordering key: an output column and its direction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderSpec {
    pub column: String,
    pub direction: SortDirection,
}

/// Ascending or descending order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SortDirection {
    Asc,
    Desc,
}

impl ViewIrV2 {
    /// The filter and every computed column's program, each with its JSON
    /// pointer relative to the view (`/filter`, `/select/<i>/value/rule`).
    #[must_use]
    pub fn rules(&self) -> Vec<(String, &RulePayloadV3)> {
        let filter = self.filter.iter().map(|rule| ("/filter".to_owned(), rule));
        let computed = self
            .select
            .iter()
            .enumerate()
            .filter_map(|(index, column)| match &column.value {
                ViewValue::Computed { rule } => {
                    Some((format!("/select/{index}/value/rule"), rule.as_ref()))
                }
                ViewValue::Field { .. } | ViewValue::Aggregate { .. } => None,
            });
        filter.chain(computed).collect()
    }

    /// Every stored path the view reads outside its programs (field and
    /// aggregate columns, and group keys), each with its JSON pointer
    /// relative to the view.
    #[must_use]
    pub fn paths(&self) -> Vec<(String, ViewPath)> {
        let columns = self
            .select
            .iter()
            .enumerate()
            .filter_map(|(index, column)| match &column.value {
                ViewValue::Field { path }
                | ViewValue::Aggregate {
                    path: Some(path), ..
                } => Some((format!("/select/{index}/value/path"), path.clone())),
                ViewValue::Computed { .. } | ViewValue::Aggregate { path: None, .. } => None,
            });
        let groups = self.group_by.iter().enumerate().map(|(index, property)| {
            (
                format!("/groupBy/{index}"),
                ViewPath {
                    hops: Vec::new(),
                    property: property.clone(),
                },
            )
        });
        columns.chain(groups).collect()
    }
}
