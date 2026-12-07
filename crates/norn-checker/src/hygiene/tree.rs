//! Slot-constrained edit distance over ordered trees of normalized IR values.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use crate::structural::normalizer::{CanonicalNormalizer, NormExpr};

use super::index::members;

pub(super) struct Tree {
    label: String,
    slot: Option<String>,
    children: Vec<Self>,
    pub size: usize,
}

impl Tree {
    pub(super) fn new(label: impl Into<String>, children: Vec<Self>) -> Self {
        let size = children
            .iter()
            .fold(1_usize, |size, child| size.saturating_add(child.size));
        Self {
            label: label.into(),
            slot: None,
            children,
            size,
        }
    }

    pub(super) fn slot(mut self, slot: &str) -> Self {
        self.slot = Some(slot.to_owned());
        self
    }

    pub(super) fn json(value: &JsonValue) -> Self {
        match value {
            JsonValue::Object(_) => Self::new(
                "record",
                members(value)
                    .map(|(key, value)| Self::json(value).slot(key))
                    .collect(),
            ),
            JsonValue::Array(items) => Self::new("list", items.iter().map(Self::json).collect()),
            JsonValue::String(value) => Self::new(format!("text:{value}"), Vec::new()),
            JsonValue::Number(value) => Self::new(format!("number:{value}"), Vec::new()),
            JsonValue::Bool(value) => Self::new(format!("bool:{value}"), Vec::new()),
            JsonValue::Null => Self::new("null", Vec::new()),
        }
    }

    pub(super) fn expression(source: &str) -> Self {
        let normalized = CanonicalNormalizer::normalize(source);
        let names = normalized
            .var_map
            .iter()
            .map(|(name, &slot)| (slot, name.as_str()))
            .collect();
        Self::expression_tree(&normalized.expr, &names)
    }

    fn expression_tree(expression: &NormExpr, names: &BTreeMap<usize, &str>) -> Self {
        let children = |expressions: &[NormExpr]| {
            expressions
                .iter()
                .map(|expr| Self::expression_tree(expr, names))
                .collect()
        };
        match expression {
            NormExpr::And(items) => Self::new("and", children(items)),
            NormExpr::Or(items) => Self::new("or", children(items)),
            NormExpr::Add(items) => Self::new("add", children(items)),
            NormExpr::Mul(items) => Self::new("multiply", children(items)),
            NormExpr::Call(name, args) => Self::new(format!("call:{name}"), children(args)),
            NormExpr::Not(child) => Self::new("not", vec![Self::expression_tree(child, names)]),
            NormExpr::Neg(child) => Self::new("negate", vec![Self::expression_tree(child, names)]),
            NormExpr::Eq(left, right) => binary("equal", left, right, names),
            NormExpr::Ne(left, right) => binary("not-equal", left, right, names),
            NormExpr::Lt(left, right) => binary("less", left, right, names),
            NormExpr::Le(left, right) => binary("less-or-equal", left, right, names),
            NormExpr::Var(id) => Self::new(
                format!("field:{}", names.get(id).copied().unwrap_or_default()),
                Vec::new(),
            ),
            NormExpr::Raw(source) => Self::new(format!("source:{}", source.trim()), Vec::new()),
            NormExpr::Str(value) => Self::new(format!("text:{value}"), Vec::new()),
            NormExpr::Bool(value) => Self::new(format!("bool:{value}"), Vec::new()),
            NormExpr::Int(value) => Self::new(format!("number:{value}"), Vec::new()),
            NormExpr::Null => Self::new("null", Vec::new()),
        }
    }

    pub(super) fn features(&self) -> BTreeSet<(Option<&str>, &str, usize)> {
        let mut counts = BTreeMap::new();
        let mut pending = vec![self];
        while let Some(node) = pending.pop() {
            let count = counts
                .entry((node.slot.as_deref(), node.label.as_str()))
                .or_insert(0_usize);
            *count = count.saturating_add(1);
            pending.extend(&node.children);
        }
        counts
            .into_iter()
            .flat_map(|((slot, label), count)| {
                (0..count).map(move |occurrence| (slot, label, occurrence))
            })
            .collect()
    }

    /// Inserting or deleting a subtree costs its size. Relabeling costs one,
    /// and semantic record slots can only align with the same slot.
    pub(super) fn distance(&self, other: &Self) -> usize {
        let subtree_cost = self.size.saturating_add(other.size);
        if self.slot != other.slot {
            return subtree_cost;
        }
        let relabel = usize::from(self.label != other.label);
        if self.children.is_empty() || other.children.is_empty() {
            return relabel.saturating_add(subtree_cost.saturating_sub(2));
        }
        let mut first_column = 0_usize;
        let mut sum = 0_usize;
        let mut costs: Vec<_> = other
            .children
            .iter()
            .map(|child| {
                sum = sum.saturating_add(child.size);
                sum
            })
            .collect();
        for left in &self.children {
            let mut diagonal = first_column;
            first_column = first_column.saturating_add(left.size);
            let mut previous = first_column;
            for (above, right) in costs.iter_mut().zip(&other.children) {
                let current = above
                    .saturating_add(left.size)
                    .min(previous.saturating_add(right.size))
                    .min(diagonal.saturating_add(left.distance(right)));
                diagonal = *above;
                *above = current;
                previous = current;
            }
        }
        relabel.saturating_add(costs.last().copied().unwrap_or_default())
    }
}

fn binary(label: &str, left: &NormExpr, right: &NormExpr, names: &BTreeMap<usize, &str>) -> Tree {
    Tree::new(
        label,
        vec![
            Tree::expression_tree(left, names),
            Tree::expression_tree(right, names),
        ],
    )
}
