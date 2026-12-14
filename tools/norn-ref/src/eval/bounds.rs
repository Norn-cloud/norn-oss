use std::borrow::Cow;

use super::Registers;
use crate::ir::{Op, Param};
use crate::value::{MAX_LIST_CANONICAL_BYTES, MAX_LIST_ITEMS, MAX_TEXT_BYTES, Ty, text_weight};

/// Static structural walk weight matching `norn-core`'s `Abs::weight` under clamped limits.
pub(super) fn type_weight(ty: &Ty) -> u64 {
    let (nodes, text) = walk_cost(ty);
    nodes.saturating_add(text)
}

fn walk_cost(ty: &Ty) -> (u64, u64) {
    match ty {
        Ty::Text { max_bytes } => (1, text_weight(*max_bytes).saturating_sub(1)),
        Ty::Option { inner } => {
            let (n, t) = walk_cost(inner);
            (n.saturating_add(1), t)
        }
        Ty::List { elem, max_len } => {
            let len = u64::try_from((*max_len).min(MAX_LIST_ITEMS)).unwrap_or(u64::MAX);
            let (n, t) = walk_cost(elem);
            let cap = MAX_LIST_CANONICAL_BYTES * 8 / 64;
            (
                n.saturating_mul(len).saturating_add(1),
                t.saturating_mul(len).min(cap),
            )
        }
        Ty::Record { members } => members
            .values()
            .fold((1_u64, 0_u64), |(nodes, text), field| {
                let (n, t) = walk_cost(field);
                (nodes.saturating_add(n), text.saturating_add(t))
            }),
        _ => (1, 0),
    }
}

fn merge_ty(a: Option<&Ty>, b: Option<&Ty>, declared: &Ty) -> Ty {
    match declared {
        Ty::Text { max_bytes: d } => {
            let max_bytes = match (a, b) {
                (Some(Ty::Text { max_bytes: x }), Some(Ty::Text { max_bytes: y })) => {
                    (*x).max(*y).min(*d)
                }
                (Some(Ty::Text { max_bytes: s }), None) => (*s).min(*d),
                _ => *d,
            };
            Ty::Text {
                max_bytes: max_bytes.min(MAX_TEXT_BYTES),
            }
        }
        Ty::Option { inner: d } => {
            let inner = match (a, b) {
                (Some(Ty::Option { inner: x }), Some(Ty::Option { inner: y })) => {
                    merge_ty(Some(x), Some(y), d)
                }
                (Some(Ty::Option { inner: s }), None) => merge_ty(Some(s), None, d),
                (Some(s), None) => merge_ty(Some(s), None, d),
                _ => merge_ty(None, None, d),
            };
            Ty::Option {
                inner: Box::new(inner),
            }
        }
        Ty::List {
            elem: de,
            max_len: dl,
        } => {
            let (elem, max_len) = match (a, b) {
                (
                    Some(Ty::List {
                        elem: x,
                        max_len: xl,
                    }),
                    Some(Ty::List {
                        elem: y,
                        max_len: yl,
                    }),
                ) => (merge_ty(Some(x), Some(y), de), (*xl).max(*yl).min(*dl)),
                (
                    Some(Ty::List {
                        elem: s,
                        max_len: sl,
                    }),
                    None,
                ) => (merge_ty(Some(s), None, de), (*sl).min(*dl)),
                _ => (merge_ty(None, None, de), *dl),
            };
            Ty::List {
                elem: Box::new(elem),
                max_len: max_len.min(MAX_LIST_ITEMS),
            }
        }
        Ty::Record { members: dm } => {
            let members = match (a, b) {
                (Some(Ty::Record { members: am }), Some(Ty::Record { members: bm }))
                    if am.keys().eq(dm.keys()) && bm.keys().eq(dm.keys()) =>
                {
                    am.iter()
                        .zip(bm.values())
                        .zip(dm.values())
                        .map(|(((k, at), bt), dt)| (k.clone(), merge_ty(Some(at), Some(bt), dt)))
                        .collect()
                }
                (Some(Ty::Record { members: sm }), None) if sm.keys().eq(dm.keys()) => sm
                    .iter()
                    .zip(dm.values())
                    .map(|((k, st), dt)| (k.clone(), merge_ty(Some(st), None, dt)))
                    .collect(),
                _ => dm
                    .iter()
                    .map(|(k, dt)| (k.clone(), merge_ty(None, None, dt)))
                    .collect(),
            };
            Ty::Record { members }
        }
        _ => declared.clone(),
    }
}

fn narrow(src: &Ty, dst: &Ty) -> Ty {
    merge_ty(Some(src), None, dst)
}

pub(super) fn effective_slot_ty(op: &Op, ty: &Ty, regs: &Registers, param_defs: &[Param]) -> Ty {
    let slot_ty = |id: &u32| regs.get(id).map(|s| &s.ty);
    let inferred: Option<Cow<'_, Ty>> = match op {
        Op::Param { param } => param_defs.get(*param).map(|d| Cow::Borrowed(&d.ty)),
        Op::Un { fun, arg: id } if fun == "trim" => slot_ty(id).map(Cow::Borrowed),
        Op::Declassify { value: id, .. } | Op::Endorse { value: id, .. } => {
            slot_ty(id).map(Cow::Borrowed)
        }
        Op::Unwrap { value } => match slot_ty(value) {
            Some(Ty::Option { inner }) => Some(Cow::Borrowed(inner)),
            _ => None,
        },
        Op::Field { record, field } => match slot_ty(record) {
            Some(Ty::Record { members }) => members.get(field).map(Cow::Borrowed),
            _ => None,
        },
        Op::Take { text, count } => match slot_ty(text) {
            Some(Ty::Text { max_bytes: src }) => {
                let lim = usize::try_from(*count).unwrap_or(usize::MAX);
                Some(Cow::Owned(Ty::Text {
                    max_bytes: (*src).min(MAX_TEXT_BYTES).min(lim.saturating_mul(4)),
                }))
            }
            _ => None,
        },
        Op::Tokens {
            text,
            max_count,
            max_bytes,
        } => match slot_ty(text) {
            Some(Ty::Text { max_bytes: src }) => {
                let src = (*src).min(MAX_TEXT_BYTES);
                let bytes = src.min(usize::try_from(*max_bytes).unwrap_or(usize::MAX));
                let count = if bytes == 0 {
                    0
                } else {
                    src.div_ceil(2)
                        .min(usize::try_from(*max_count).unwrap_or(usize::MAX))
                };
                Some(Cow::Owned(Ty::List {
                    elem: Box::new(Ty::Text { max_bytes: bytes }),
                    max_len: count,
                }))
            }
            _ => None,
        },
        Op::Bin { fun, .. } if fun == "nearest-quotients" => match ty {
            Ty::List { elem, max_len } => {
                return Ty::List {
                    elem: Box::new(merge_ty(None, None, elem)),
                    max_len: (*max_len).min(2),
                };
            }
            _ => None,
        },
        Op::Record { fields } => match ty {
            Ty::Record { members } if fields.keys().eq(members.keys()) => {
                return Ty::Record {
                    members: fields
                        .iter()
                        .zip(members.values())
                        .map(|((k, id), m)| (k.clone(), merge_ty(slot_ty(id), None, m)))
                        .collect(),
                };
            }
            _ => None,
        },
        Op::List { items } => match ty {
            Ty::List { elem, max_len } => {
                let mut acc: Option<Ty> = None;
                for id in items {
                    if let Some(st) = slot_ty(id) {
                        let item = narrow(st, elem);
                        acc = Some(acc.map_or_else(
                            || item.clone(),
                            |a| merge_ty(Some(&a), Some(&item), elem),
                        ));
                    }
                }
                return Ty::List {
                    elem: Box::new(acc.unwrap_or_else(|| merge_ty(None, None, elem))),
                    max_len: items.len().min(*max_len).min(MAX_LIST_ITEMS),
                };
            }
            _ => None,
        },
        Op::ListConcat { lhs, rhs } => match (ty, slot_ty(lhs), slot_ty(rhs)) {
            (
                Ty::List { elem, max_len },
                Some(Ty::List {
                    elem: le,
                    max_len: ll,
                }),
                Some(Ty::List {
                    elem: re,
                    max_len: rl,
                }),
            ) => {
                let (lc, rc) = ((*ll).min(MAX_LIST_ITEMS), (*rl).min(MAX_LIST_ITEMS));
                let e = match (lc > 0, rc > 0) {
                    (true, true) => {
                        merge_ty(Some(&narrow(le, elem)), Some(&narrow(re, elem)), elem)
                    }
                    (true, false) => narrow(le, elem),
                    (false, true) => narrow(re, elem),
                    (false, false) => merge_ty(None, None, elem),
                };
                return Ty::List {
                    elem: Box::new(e),
                    max_len: lc.saturating_add(rc).min(*max_len).min(MAX_LIST_ITEMS),
                };
            }
            _ => None,
        },
        _ => None,
    };
    merge_ty(inferred.as_deref(), None, ty)
}
