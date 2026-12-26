use std::ops::Range;

use serde::{Deserialize, Serialize};

pub const MAX_TEXT_BYTES: usize = 32_768;
pub const MAX_TEXT_OPS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextOp {
    pub pos: usize,
    #[serde(default)]
    pub delete: usize,
    #[serde(default)]
    pub insert: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditError {
    TooManyOps,
    Unordered,
    OutOfBounds,
    TooLong { max_bytes: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Earlier,
    Later,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextEdit(Vec<TextOp>);

impl TextOp {
    const fn end(&self) -> usize {
        self.pos.saturating_add(self.delete)
    }
}

impl TextEdit {
    pub fn new(ops: Vec<TextOp>) -> Result<Self, EditError> {
        if ops.len() > MAX_TEXT_OPS {
            return Err(EditError::TooManyOps);
        }
        let mut reached = 0;
        for op in &ops {
            if op.pos < reached {
                return Err(EditError::Unordered);
            }
            reached = op.end();
        }
        Ok(Self(ops))
    }

    #[must_use]
    pub fn ops(&self) -> &[TextOp] {
        &self.0
    }

    #[must_use]
    pub fn fits(&self, text: &str) -> bool {
        self.0
            .last()
            .is_none_or(|op| op.end() <= text.chars().count())
    }
}

pub fn apply(text: &str, edit: &TextEdit, max_bytes: usize) -> Result<String, EditError> {
    let mut rest = text.chars();
    let mut at = 0;
    let mut edited = String::new();
    for op in &edit.0 {
        for _ in at..op.pos {
            edited.push(rest.next().ok_or(EditError::OutOfBounds)?);
        }
        edited.push_str(&op.insert);
        for _ in 0..op.delete {
            rest.next().ok_or(EditError::OutOfBounds)?;
        }
        at = op.end();
    }
    edited.push_str(rest.as_str());
    let max_bytes = max_bytes.min(MAX_TEXT_BYTES);
    if edited.len() > max_bytes {
        return Err(EditError::TooLong { max_bytes });
    }
    Ok(edited)
}

fn shared(before: &str, after: &str) -> (usize, usize) {
    let prefix = before
        .chars()
        .zip(after.chars())
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = before
        .chars()
        .rev()
        .zip(after.chars().rev())
        .take_while(|(left, right)| left == right)
        .count();
    (prefix, suffix)
}

#[must_use]
pub fn difference(before: &str, after: &str) -> TextEdit {
    let old = before.chars().count();
    let new = after.chars().count();
    let (prefix, suffix) = shared(before, after);
    let suffix = suffix.min(old.min(new).saturating_sub(prefix));
    let kept = prefix.saturating_add(suffix);
    let op = TextOp {
        pos: prefix,
        delete: old.saturating_sub(kept),
        insert: after
            .chars()
            .skip(prefix)
            .take(new.saturating_sub(kept))
            .collect(),
    };
    if op.delete == 0 && op.insert.is_empty() {
        return TextEdit::default();
    }
    TextEdit(vec![op])
}

fn shift(other: &[TextOp], at: usize, side: Side) -> usize {
    other
        .iter()
        .take_while(|op| op.pos < at || (op.pos == at && side == Side::Later))
        .fold(at, |moved, op| {
            moved
                .saturating_sub(op.delete.min(at.saturating_sub(op.pos)))
                .saturating_add(op.insert.chars().count())
        })
}

fn keep_delete(ops: &mut Vec<TextOp>, other: &[TextOp], from: usize, to: usize) {
    if from < to {
        ops.push(TextOp {
            pos: shift(other, from, Side::Later),
            delete: to.saturating_sub(from),
            insert: String::new(),
        });
    }
}

#[must_use]
pub fn transform(edit: &TextEdit, other: &TextEdit, side: Side) -> TextEdit {
    let other = other.ops();
    let mut ops = Vec::new();
    for op in &edit.0 {
        if !op.insert.is_empty() {
            ops.push(TextOp {
                pos: shift(other, op.pos, side),
                delete: 0,
                insert: op.insert.clone(),
            });
        }
        let end = op.end();
        let mut at = op.pos;
        for seen in other.iter().take_while(|seen| seen.pos < end) {
            keep_delete(&mut ops, other, at, seen.pos);
            at = at.max(seen.end());
        }
        keep_delete(&mut ops, other, at, end);
    }
    TextEdit(ops)
}

fn unclear(before: &str, after: &str) -> Range<usize> {
    let old = before.chars().count();
    let new = after.chars().count();
    let (prefix, suffix) = shared(before, after);
    let kept = prefix.saturating_add(suffix);
    if before == after {
        0..0
    } else if new < old && kept >= new {
        let removed = old.saturating_sub(new);
        new.saturating_sub(suffix)..prefix.saturating_add(removed)
    } else if kept >= old {
        old.saturating_sub(suffix)..prefix
    } else {
        prefix..old.saturating_sub(suffix)
    }
}

fn touches(edit: &TextEdit, range: &Range<usize>) -> bool {
    !range.is_empty()
        && edit.0.iter().any(|op| {
            let puts = !op.insert.is_empty() && range.contains(&op.pos);
            let takes = op.delete > 0 && op.pos < range.end && op.end() > range.start;
            puts || takes
        })
}

pub fn rebase(
    mut edit: TextEdit,
    base: &str,
    later: &[String],
    max_bytes: usize,
) -> Result<Option<String>, EditError> {
    if !edit.fits(base) {
        return Err(EditError::OutOfBounds);
    }
    let mut text = base;
    for next in later {
        if touches(&edit, &unclear(text, next)) {
            return Ok(None);
        }
        edit = transform(&edit, &difference(text, next), Side::Later);
        text = next;
    }
    apply(text, &edit, max_bytes).map(Some)
}
