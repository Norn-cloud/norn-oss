//! The bound for either of two abstract values.
use std::collections::BTreeSet;

use super::{Lin, Val};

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
        // A missing/null branch does not erase the other branch's record
        // shape: later projections still need its recursive copy bound.
        (Some(fields), None) if !b.record && b.origin.is_none() => Some(fields.clone()),
        (None, Some(fields)) if !a.record && a.origin.is_none() => Some(fields.clone()),
        _ => None,
    };
    Val {
        size: a.size.max(&b.size),
        literal_copy_size: match (&a.literal_copy_size, &b.literal_copy_size) {
            (Some(a), Some(b)) => Some(a.max(b)),
            _ => None,
        },
        copy_size: match (&a.copy_size, &b.copy_size) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (Some(left), None) => Some(left.max(&b.size)),
            (None, Some(right)) => Some(right.max(&a.size)),
            (None, None) => None,
        },
        count: a.count.max(b.count),
        items_copy_size: match (&a.items_copy_size, &b.items_copy_size) {
            (Some(left), Some(right)) => Some(left.max(right)),
            _ => None,
        },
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
