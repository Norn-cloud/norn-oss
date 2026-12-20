use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::core::{BinOp, Literal, Op, RulePayloadV3};
use super::ty::{CoreType, QuantityTy, widest_decimal};
use crate::SliceKey;
use crate::entity_v2::link::LinkId;
use crate::entity_v2::object::{ObjectTypeName, PropertyId};
use crate::{Rounding, UnitRef};

#[doc = " A canonical Tier-2 view over one object type."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewIrV2 {
    #[doc = " `namespace.view_name`."]
    pub view_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<super::presentation::Presentation>,
    #[doc = " The object type whose rows the view reads."]
    pub from: ObjectTypeName,
    #[doc = " Every declared link chain a column or the filter reads through."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joins: Vec<DeclaredLinkJoin>,
    #[doc = " The boolean row predicate; every row is kept when absent."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<RulePayloadV3>,
    #[doc = " Stored properties of `from` that partition the kept rows."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_by: Vec<PropertyId>,
    #[doc = " Output columns in order."]
    pub select: Vec<ViewColumn>,
    #[doc = " Output ordering, by output column."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order_by: Vec<OrderSpec>,
    #[doc = " Rows returned when the caller names no limit."]
    pub default_limit: u32,
    #[doc = " The most rows a caller may ask for."]
    pub max_limit: u32,
    #[doc = " The access policy whose reveal grants cover the view's outputs."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
}

#[doc = " A declared link chain from the view's row to `target`."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredLinkJoin {
    pub hops: Vec<LinkId>,
    pub target: ObjectTypeName,
}

#[doc = " A stored property reached from the view's row through zero or more links."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewPath {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<LinkId>,
    pub property: PropertyId,
}

#[doc = " One named, typed output column."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewColumn {
    pub name: String,
    pub ty: CoreType,
    pub value: ViewValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency_source: Option<crate::metric::DimensionPath>,
}

impl ViewColumn {
    #[must_use]
    pub fn stored_path(&self) -> Option<&ViewPath> {
        match &self.value {
            ViewValue::Field { path } => Some(path),
            ViewValue::Aggregate {
                fun: AggFn::Avg | AggFn::Sum | AggFn::Max | AggFn::Min,
                path: Some(path),
            } if path.hops.is_empty() => Some(path),
            ViewValue::Computed { .. } | ViewValue::Aggregate { .. } => None,
        }
    }
}

#[doc = " What an output column holds, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ViewValue {
    #[doc = " A stored property of the row or of a linked row."]
    Field { path: ViewPath },
    #[doc = " A core program over the row."]
    Computed { rule: Box<RulePayloadV3> },
    #[doc = " An exact aggregate over each group's rows."]
    Aggregate {
        fun: AggFn,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<ViewPath>,
    },
}

#[doc = " An exact aggregate: `count` takes no column, the others one stored column."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum AggFn {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[doc = " One ordering key: an output column and its direction."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrderSpec {
    pub column: String,
    pub direction: SortDirection,
}

#[doc = " Ascending or descending order."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SortDirection {
    Asc,
    Desc,
}

pub const AVG_MIN_SCALE: u8 = 6;

#[must_use]
pub fn average_type(source_scale: u8, unit: Option<&UnitRef>) -> Option<CoreType> {
    let scale = source_scale.max(AVG_MIN_SCALE);
    let mut amount = widest_decimal(scale);
    if amount.scale != scale {
        return None;
    }
    amount.rounding = Some(Rounding::HalfEven);
    let result = if let Some(unit) = unit {
        CoreType::Quantity(Box::new(QuantityTy {
            amount,
            unit: unit.clone(),
        }))
    } else {
        CoreType::Decimal(Box::new(amount))
    };
    Some(CoreType::Option {
        inner: Box::new(result),
    })
}

#[must_use]
pub fn is_view_scalar(ty: &CoreType) -> bool {
    match ty.non_optional() {
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Date
        | CoreType::Instant => true,
        CoreType::Option { .. }
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

#[must_use]
pub fn fixed_currencies(view: &ViewIrV2) -> BTreeMap<&PropertyId, BTreeSet<&str>> {
    let mut fixed = BTreeMap::<_, BTreeSet<_>>::new();
    let Some(filter) = &view.filter else {
        return fixed;
    };
    let [row] = filter.slice.as_slice() else {
        return fixed;
    };
    if row.object_type != view.from || row.optional || row.key != SliceKey::TriggerObject {
        return fixed;
    }
    let body = &filter.program.body;
    let ops: BTreeMap<_, _> = body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .collect();
    let mut required = BTreeSet::from([body.result]);
    for binding in body.lets.iter().rev() {
        if !required.remove(&binding.id) {
            continue;
        }
        let Op::Bin { fun, lhs, rhs } = &binding.op else {
            continue;
        };
        if *fun == BinOp::And {
            required.extend([*lhs, *rhs]);
        } else if *fun == BinOp::Eq {
            for (field, constant) in [(lhs, rhs), (rhs, lhs)] {
                if let Some(Op::Read { path }) = ops.get(field).copied()
                    && path.alias == row.name
                    && path.hops.is_empty()
                    && let Some(Op::Const {
                        value: Literal::Text(code) | Literal::Enum(code),
                    }) = ops.get(constant).copied()
                    && crate::is_currency_code(code)
                {
                    fixed
                        .entry(&path.property)
                        .or_default()
                        .insert(code.as_str());
                }
            }
        }
    }
    fixed
}

impl ViewIrV2 {
    #[must_use]
    pub fn uses_measure_sources(&self) -> bool {
        self.presentation.is_some()
            || self.select.iter().any(|column| {
                matches!(
                    column.value,
                    ViewValue::Aggregate {
                        fun: AggFn::Avg,
                        ..
                    }
                )
            })
    }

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
