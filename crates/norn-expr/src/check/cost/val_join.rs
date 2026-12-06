//! The bound for either of two abstract values.
use std::collections::BTreeSet;

use super::{Lin, Path, Val};

/// Optional recursive copy bounds carried by an abstract value.
#[derive(Debug, Clone, Default)]
pub(super) struct CopyBounds {
    /// The recursive size after projecting a checked temporal Dynamic to its
    /// canonical JSON string. Other values use `size` for their copy bound.
    pub(super) scalar: Option<Lin>,
    /// Lists: an aggregate upper bound on the shallow bytes of all elements.
    pub(super) items: Option<Lin>,
    /// Aggregate recursive copy bound for a constructed list.
    pub(super) literal: Option<Lin>,
}

impl CopyBounds {
    pub(super) const fn with_scalar(scalar: Lin) -> Self {
        Self {
            scalar: Some(scalar),
            items: None,
            literal: None,
        }
    }

    pub(super) const fn with_items(items: Lin) -> Self {
        Self {
            scalar: None,
            items: Some(items),
            literal: None,
        }
    }

    pub(super) const fn with_literal(literal: Lin) -> Self {
        Self {
            scalar: None,
            items: None,
            literal: Some(literal),
        }
    }

    pub(super) fn map_paths(&self, f: &impl Fn(&Path) -> Option<Path>) -> Self {
        Self {
            scalar: self.scalar.as_ref().map(|size| size.map_paths(f)),
            items: self.items.as_ref().map(|size| size.map_paths(f)),
            literal: self.literal.as_ref().map(|size| size.map_paths(f)),
        }
    }

    pub(super) fn join(a: &Val, b: &Val) -> Self {
        Self {
            scalar: match (&a.copy.scalar, &b.copy.scalar) {
                (Some(left), Some(right)) => Some(left.max(right)),
                (Some(left), None) => Some(left.max(&b.size)),
                (None, Some(right)) => Some(right.max(&a.size)),
                (None, None) => None,
            },
            items: match (&a.copy.items, &b.copy.items) {
                (Some(left), Some(right)) => Some(left.max(right)),
                _ => None,
            },
            literal: match (&a.copy.literal, &b.copy.literal) {
                (Some(left), Some(right)) => Some(left.max(right)),
                _ => None,
            },
        }
    }
}

/// A bound for either of two values.
pub(super) fn join(a: &Val, b: &Val) -> Val {
    let elem = match (&a.elem, &b.elem) {
        (Some(x), Some(y)) => Some(Box::new(join(x, y))),
        (Some(x), None) | (None, Some(x)) => Some(x.clone()),
        (None, None) => None,
    };
    let mut markers = a.markers.clone();
    markers.extend(b.markers.iter().filter(|m| !a.markers.contains(m)));
    let fields = match (&a.fields, &b.fields) {
        (Some(x), Some(y)) => {
            let missing = Val {
                size: Lin::constant(1),
                ..Val::default()
            };
            let names: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            Some(
                names
                    .into_iter()
                    .map(|name| {
                        (
                            name.clone(),
                            join(
                                x.get(name).unwrap_or(&missing),
                                y.get(name).unwrap_or(&missing),
                            ),
                        )
                    })
                    .collect(),
            )
        }
        (Some(fields), None) if !b.record && b.origin.is_none() => Some(fields.clone()),
        (None, Some(fields)) if !a.record && a.origin.is_none() => Some(fields.clone()),
        _ => None,
    };
    Val {
        size: a.size.max(&b.size),
        copy: CopyBounds::join(a, b),
        count: a.count.max(b.count),
        origin: if a.origin == b.origin {
            a.origin.clone()
        } else {
            None
        },
        elem,
        markers,
        fields,
        record: a.record || b.record,
    }
}
