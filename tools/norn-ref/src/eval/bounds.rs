use super::Registers;
use crate::ir::{Op, Param};
use crate::value::{MAX_LIST_CANONICAL_BYTES, MAX_TEXT_BYTES, Ty, text_weight};

// Mirror value::MAX_LIST_ITEMS / norn-ir's hard collection item limit without linking the engine.
pub(super) const MAX_LIST_ITEMS: usize = 10_000;

// Static structural walk weight matching norn-core's Abs::weight formula under
// clamped hard limits (MAX_TEXT_BYTES, MAX_LIST_ITEMS). norn-ref keeps its
// 1-unit per-binding convention plus new-op extras rather than global cost
// parity with norn-core.
pub(super) fn type_weight(ty: &Ty) -> u64 {
    let (nodes, text) = walk_cost(ty);
    nodes.saturating_add(text)
}

// Match the engine's conservative eight-byte pre-normalization allowance
// per canonical byte. This cap never discounts the list's structural work.
fn walk_cost(ty: &Ty) -> (u64, u64) {
    match ty {
        Ty::Text { max_bytes } => (1, text_weight(*max_bytes).saturating_sub(1)),
        Ty::Option { inner } => {
            let (nodes, text) = walk_cost(inner);
            (nodes.saturating_add(1), text)
        }
        Ty::List { elem, max_len } => {
            let len = u64::try_from((*max_len).min(MAX_LIST_ITEMS)).unwrap_or(u64::MAX);
            let (nodes, text) = walk_cost(elem);
            let cap = MAX_LIST_CANONICAL_BYTES * 8 / 64;
            (
                nodes.saturating_mul(len).saturating_add(1),
                text.saturating_mul(len).min(cap),
            )
        }
        Ty::Record { members } => members
            .values()
            .fold((1_u64, 0_u64), |(nodes, text), field| {
                let (n, t) = walk_cost(field);
                (nodes.saturating_add(n), text.saturating_add(t))
            }),
        Ty::Bool
        | Ty::Int { .. }
        | Ty::Decimal(_)
        | Ty::Quantity { .. }
        | Ty::Currency
        | Ty::Enum { .. }
        | Ty::Instant
        | Ty::Duration
        | Ty::Date
        | Ty::JsonExt => (1, 0),
    }
}

fn clamp_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Text { max_bytes } => Ty::Text {
            max_bytes: (*max_bytes).min(MAX_TEXT_BYTES),
        },
        Ty::Option { inner } => Ty::Option {
            inner: Box::new(clamp_ty(inner)),
        },
        Ty::List { elem, max_len } => Ty::List {
            elem: Box::new(clamp_ty(elem)),
            max_len: (*max_len).min(MAX_LIST_ITEMS),
        },
        Ty::Record { members } => Ty::Record {
            members: members
                .iter()
                .map(|(name, member)| (name.clone(), clamp_ty(member)))
                .collect(),
        },
        Ty::Bool
        | Ty::Int { .. }
        | Ty::Decimal(_)
        | Ty::Quantity { .. }
        | Ty::Currency
        | Ty::Enum { .. }
        | Ty::Instant
        | Ty::Duration
        | Ty::Date
        | Ty::JsonExt => ty.clone(),
    }
}

fn narrow_ty(inferred: &Ty, declared: &Ty) -> Ty {
    match (inferred, declared) {
        (Ty::Text { max_bytes: src }, Ty::Text { max_bytes: dst }) => Ty::Text {
            max_bytes: (*src).min(*dst).min(MAX_TEXT_BYTES),
        },
        (Ty::Option { inner: src }, Ty::Option { inner: dst }) => Ty::Option {
            inner: Box::new(narrow_ty(src, dst)),
        },
        (src, Ty::Option { inner: dst }) => Ty::Option {
            inner: Box::new(narrow_ty(src, dst)),
        },
        (
            Ty::List {
                elem: src_elem,
                max_len: src_len,
            },
            Ty::List {
                elem: dst_elem,
                max_len: dst_len,
            },
        ) => Ty::List {
            elem: Box::new(narrow_ty(src_elem, dst_elem)),
            max_len: (*src_len).min(*dst_len).min(MAX_LIST_ITEMS),
        },
        (Ty::Record { members: src }, Ty::Record { members: dst }) if src.keys().eq(dst.keys()) => {
            Ty::Record {
                members: src
                    .iter()
                    .zip(dst.values())
                    .map(|((name, src_ty), dst_ty)| (name.clone(), narrow_ty(src_ty, dst_ty)))
                    .collect(),
            }
        }
        _ => clamp_ty(declared),
    }
}

fn join_ty(left: &Ty, right: &Ty, declared: &Ty) -> Ty {
    match (left, right, declared) {
        (Ty::Text { max_bytes: a }, Ty::Text { max_bytes: b }, Ty::Text { max_bytes: cap }) => {
            Ty::Text {
                max_bytes: (*a).max(*b).min(*cap).min(MAX_TEXT_BYTES),
            }
        }
        (Ty::Option { inner: a }, Ty::Option { inner: b }, Ty::Option { inner: cap }) => {
            Ty::Option {
                inner: Box::new(join_ty(a, b, cap)),
            }
        }
        (
            Ty::List {
                elem: a_elem,
                max_len: a_len,
            },
            Ty::List {
                elem: b_elem,
                max_len: b_len,
            },
            Ty::List {
                elem: cap_elem,
                max_len: cap_len,
            },
        ) => Ty::List {
            elem: Box::new(join_ty(a_elem, b_elem, cap_elem)),
            max_len: (*a_len).max(*b_len).min(*cap_len).min(MAX_LIST_ITEMS),
        },
        (Ty::Record { members: a }, Ty::Record { members: b }, Ty::Record { members: cap })
            if a.keys().eq(b.keys()) && a.keys().eq(cap.keys()) =>
        {
            Ty::Record {
                members: a
                    .iter()
                    .zip(b.values())
                    .zip(cap.values())
                    .map(|(((name, a_ty), b_ty), cap_ty)| {
                        (name.clone(), join_ty(a_ty, b_ty, cap_ty))
                    })
                    .collect(),
            }
        }
        _ => clamp_ty(declared),
    }
}

fn effective_list_ty(items: &[u32], ty: &Ty, regs: &Registers) -> Ty {
    let Ty::List { elem, max_len } = ty else {
        return clamp_ty(ty);
    };
    let mut narrowed_elem: Option<Ty> = None;
    for id in items {
        if let Some(slot) = regs.get(id) {
            let item_ty = narrow_ty(&slot.ty, elem);
            narrowed_elem = Some(match narrowed_elem {
                Some(acc) => join_ty(&acc, &item_ty, elem),
                None => item_ty,
            });
        }
    }
    Ty::List {
        elem: Box::new(narrowed_elem.unwrap_or_else(|| clamp_ty(elem))),
        max_len: items.len().min(*max_len).min(MAX_LIST_ITEMS),
    }
}

fn effective_list_concat_ty(lhs: u32, rhs: u32, ty: &Ty, regs: &Registers) -> Ty {
    if let Ty::List { elem, max_len } = ty
        && let Some(left_slot) = regs.get(&lhs)
        && let Some(right_slot) = regs.get(&rhs)
        && let Ty::List {
            elem: left_elem,
            max_len: left_len,
        } = &left_slot.ty
        && let Ty::List {
            elem: right_elem,
            max_len: right_len,
        } = &right_slot.ty
    {
        let left_cap = (*left_len).min(MAX_LIST_ITEMS);
        let right_cap = (*right_len).min(MAX_LIST_ITEMS);
        let narrowed_elem = match (left_cap > 0, right_cap > 0) {
            (true, true) => {
                let fitted_left = narrow_ty(left_elem, elem);
                let fitted_right = narrow_ty(right_elem, elem);
                join_ty(&fitted_left, &fitted_right, elem)
            }
            (true, false) => narrow_ty(left_elem, elem),
            (false, true) => narrow_ty(right_elem, elem),
            (false, false) => clamp_ty(elem),
        };
        return Ty::List {
            elem: Box::new(narrowed_elem),
            max_len: left_cap
                .saturating_add(right_cap)
                .min(*max_len)
                .min(MAX_LIST_ITEMS),
        };
    }
    clamp_ty(ty)
}

pub(super) fn effective_slot_ty(op: &Op, ty: &Ty, regs: &Registers, param_defs: &[Param]) -> Ty {
    match op {
        Op::Param { param } => param_defs
            .get(*param)
            .map_or_else(|| clamp_ty(ty), |def| narrow_ty(&def.ty, ty)),
        Op::Bin { fun, .. } if fun == "nearest-quotients" => {
            if let Ty::List { elem, max_len } = ty {
                return Ty::List {
                    elem: Box::new(clamp_ty(elem)),
                    max_len: (*max_len).min(2),
                };
            }
            clamp_ty(ty)
        }
        Op::Un { fun, arg } if fun == "trim" => regs
            .get(arg)
            .map_or_else(|| clamp_ty(ty), |slot| narrow_ty(&slot.ty, ty)),
        Op::Take { text, count } => {
            if let Some(slot) = regs.get(text)
                && let Ty::Text { max_bytes: src } = slot.ty
            {
                let limit = usize::try_from(*count).unwrap_or(usize::MAX);
                let inferred = Ty::Text {
                    max_bytes: src.min(MAX_TEXT_BYTES).min(limit.saturating_mul(4)),
                };
                return narrow_ty(&inferred, ty);
            }
            clamp_ty(ty)
        }
        Op::Tokens {
            text,
            max_count,
            max_bytes,
        } => {
            if let Some(slot) = regs.get(text)
                && let Ty::Text { max_bytes: src } = slot.ty
            {
                let src = src.min(MAX_TEXT_BYTES);
                let bytes = src.min(usize::try_from(*max_bytes).unwrap_or(usize::MAX));
                let count = if bytes == 0 {
                    0
                } else {
                    src.div_ceil(2)
                        .min(usize::try_from(*max_count).unwrap_or(usize::MAX))
                };
                let inferred = Ty::List {
                    elem: Box::new(Ty::Text { max_bytes: bytes }),
                    max_len: count,
                };
                return narrow_ty(&inferred, ty);
            }
            clamp_ty(ty)
        }
        Op::Unwrap { value } => {
            if let Some(slot) = regs.get(value)
                && let Ty::Option { inner } = &slot.ty
            {
                return narrow_ty(inner, ty);
            }
            clamp_ty(ty)
        }
        Op::Record { fields } => {
            if let Ty::Record { members } = ty
                && fields.keys().eq(members.keys())
            {
                let narrowed = fields
                    .iter()
                    .zip(members.values())
                    .map(|((name, id), member_ty)| {
                        let resolved = regs.get(id).map_or_else(
                            || clamp_ty(member_ty),
                            |slot| narrow_ty(&slot.ty, member_ty),
                        );
                        (name.clone(), resolved)
                    })
                    .collect();
                return Ty::Record { members: narrowed };
            }
            clamp_ty(ty)
        }
        Op::List { items } => effective_list_ty(items, ty, regs),
        Op::ListConcat { lhs, rhs } => effective_list_concat_ty(*lhs, *rhs, ty, regs),
        Op::Field { record, field } => {
            if let Some(slot) = regs.get(record)
                && let Ty::Record { members } = &slot.ty
                && let Some(member_ty) = members.get(field)
            {
                return narrow_ty(member_ty, ty);
            }
            clamp_ty(ty)
        }
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => regs
            .get(value)
            .map_or_else(|| clamp_ty(ty), |slot| narrow_ty(&slot.ty, ty)),
        _ => clamp_ty(ty),
    }
}
