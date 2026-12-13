//! `Op::Tokens`: the maximal runs of ASCII letters and digits of a text.
//!
//! Contract shared by [`analyze`] and [`evaluate`]:
//! - Both literal caps lie in `0..=256`, checked even when the other is zero
//!   and in dormant branches.
//! - The operand is `Text` and the binding is declared directly as
//!   `List<Text>`.
//! - Runs are found in order and each is truncated once to `max_bytes`
//!   bytes; every run is ASCII, so truncation never splits a scalar. Either
//!   cap at zero yields an empty list.
//! - Fuel is precharged through the binding's static cost: one full scan of
//!   the operand's weight on top of the declared output.
//! - Evaluation scans the operand once: it refuses the run at the declared
//!   item limit with `ListTooLong`, and defers the first token past the
//!   declared element byte limit to `TextTooLong` after the scan, the order
//!   ordinary conformance reports them in. Nothing is kept past either
//!   declared bound.

use norn_ir::ValueLimits;
use norn_ir::v2::core::{MAX_TOKEN_BYTES, MAX_TOKEN_COUNT, TrapKind};
use norn_ir::v2::ty::CoreType;

use crate::abs::{Abs, Fault};
use crate::value::Value;

fn runs(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|run| !run.is_empty())
}

fn caps(max_count: u32, max_bytes: u32) -> Result<(), String> {
    if max_count > MAX_TOKEN_COUNT || max_bytes > MAX_TOKEN_BYTES {
        return Err(format!(
            "tokens caps ({max_count}, {max_bytes}) exceed static limits \
             ({MAX_TOKEN_COUNT}, {MAX_TOKEN_BYTES})"
        ));
    }
    Ok(())
}

fn declared(ty: &CoreType) -> Option<(u32, u32)> {
    let CoreType::List { elem, max_len } = ty else {
        return None;
    };
    let CoreType::Text { max_bytes } = elem.as_ref() else {
        return None;
    };
    Some((*max_len, *max_bytes))
}

pub(crate) fn analyze(
    text: &Abs,
    (max_count, max_bytes): (u32, u32),
    ty: &CoreType,
) -> Result<(Abs, u64), String> {
    caps(max_count, max_bytes)?;
    let Abs::Text { max_bytes: len } = text else {
        return Err(format!("tokens requires a Text operand, got {text:?}"));
    };
    if declared(ty).is_none() {
        return Err(format!("tokens requires a List<Text> binding, got {ty:?}"));
    }
    let (max_len, elem_bytes) = if max_count == 0 || max_bytes == 0 {
        (0, 0)
    } else {
        (max_count.min(len.div_ceil(2)), max_bytes.min(*len))
    };
    let out = Abs::List {
        max_len,
        elem: Box::new(Abs::Text {
            max_bytes: elem_bytes,
        }),
    };
    Ok((out, text.weight()))
}

pub(crate) fn evaluate(
    text: &Value,
    (max_count, max_bytes): (u32, u32),
    ty: &CoreType,
) -> Result<Value, Fault> {
    caps(max_count, max_bytes).map_err(|_error| Fault::Shape)?;
    let (Value::Text(text), Some((max_len, elem_bytes))) = (text, declared(ty)) else {
        return Err(Fault::Shape);
    };
    if max_count == 0 || max_bytes == 0 {
        return Ok(Value::List(Vec::new()));
    }
    let limits = ValueLimits::DEFAULT;
    let item_cap = usize::try_from(limits.effective_collection_max_items(Some(max_len)))
        .map_err(|_error| Fault::Shape)?;
    let byte_cap = limits.effective_string_byte_bound(Some(elem_bytes));
    let (count, bytes) = (
        usize::try_from(max_count).map_err(|_error| Fault::Shape)?,
        usize::try_from(max_bytes).map_err(|_error| Fault::Shape)?,
    );
    let mut out = Vec::new();
    let mut too_long = false;
    for (index, run) in runs(text).take(count).enumerate() {
        if index == item_cap {
            return Err(TrapKind::ListTooLong.into());
        }
        let token = run.get(..run.len().min(bytes)).ok_or(Fault::Shape)?;
        too_long |= !u64::try_from(token.len()).is_ok_and(|len| len <= byte_cap);
        if !too_long {
            out.push(Value::Text(token.to_owned()));
        }
    }
    if too_long {
        return Err(TrapKind::TextTooLong.into());
    }
    Ok(Value::List(out))
}
