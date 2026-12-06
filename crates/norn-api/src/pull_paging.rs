//! Provider pagination contracts admitted by the common pull engine.

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::PullError;

/// How a feed's pages advance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Paging {
    /// Rows after `(version, id)`, ordered by them; a short page ends the feed.
    Keyset {
        /// Rows per page.
        #[serde(deserialize_with = "whole")]
        size: u32,
    },
    /// One authoritative snapshot without a provider page token.
    Snapshot {
        /// Maximum requested rows, also used in request templates.
        #[serde(deserialize_with = "whole")]
        size: u32,
    },
    /// A cursor identified by the final item in the page.
    LastItem {
        /// Rows per page.
        #[serde(deserialize_with = "whole")]
        size: u32,
        /// Pointer inside the final item to its cursor.
        cursor_path: String,
        /// Pointer to the explicit continuation boolean.
        has_next_path: String,
    },
    /// A provider that ends pagination by omitting or emptying its next token.
    Token {
        /// Rows per page.
        #[serde(deserialize_with = "whole")]
        size: u32,
        /// Pointer to the next token.
        next_cursor_path: String,
    },
    /// A server cursor over rows at or after the stored version.
    Cursor {
        /// Rows per page.
        #[serde(deserialize_with = "whole")]
        size: u32,
        /// Pointer to the next cursor in a response.
        next_cursor_path: String,
        /// Pointer to the boolean that says another page exists.
        has_next_path: String,
    },
}

/// A whole number however a JSON reader spelled it (`100` or `100.0`).
fn whole<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = Value::deserialize(deserializer)?;
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| {
            value
                .as_f64()
                .filter(|n| {
                    n.fract().abs() < f64::EPSILON && (0.0..=f64::from(u32::MAX)).contains(n)
                })
                .and_then(|n| format!("{n}").parse().ok())
        })
        .ok_or_else(|| serde::de::Error::custom("expected a whole number"))
}

pub(super) enum Continuation<'a> {
    Next(&'a str),
    End,
}

impl Paging {
    pub(super) const fn size(&self) -> u32 {
        match self {
            Self::Keyset { size }
            | Self::Cursor { size, .. }
            | Self::LastItem { size, .. }
            | Self::Token { size, .. }
            | Self::Snapshot { size } => *size,
        }
    }

    pub(crate) const fn set_size(&mut self, rows: u32) {
        match self {
            Self::Keyset { size }
            | Self::Cursor { size, .. }
            | Self::LastItem { size, .. }
            | Self::Token { size, .. }
            | Self::Snapshot { size } => *size = rows,
        }
    }

    pub(super) const fn resumable(&self) -> bool {
        matches!(
            self,
            Self::Cursor { .. } | Self::LastItem { .. } | Self::Token { .. }
        )
    }

    pub(super) const fn omit_empty_cursor(&self) -> bool {
        matches!(self, Self::LastItem { .. } | Self::Token { .. })
    }

    pub(super) fn pointers(&self) -> Vec<&str> {
        match self {
            Self::Cursor {
                next_cursor_path,
                has_next_path,
                ..
            } => vec![next_cursor_path, has_next_path],
            Self::LastItem {
                cursor_path,
                has_next_path,
                ..
            } => vec![cursor_path, has_next_path],
            Self::Token {
                next_cursor_path, ..
            } => vec![next_cursor_path],
            Self::Keyset { .. } | Self::Snapshot { .. } => Vec::new(),
        }
    }

    pub(super) fn continuation<'a>(
        &self,
        response: &'a RuntimeValue,
        items: &'a [RuntimeValue],
        dataset: &str,
    ) -> Result<Continuation<'a>, PullError> {
        let shape = |reason| PullError::Shape {
            dataset: dataset.to_owned(),
            reason,
        };
        let has_next = |path: &str| {
            let Some(RuntimeValue::Bool(flag)) = response.pointer(path) else {
                return Err(shape(format!("expected a boolean at {path}")));
            };
            Ok(*flag)
        };
        let required = |value: Option<&'a RuntimeValue>, path: &str| {
            value
                .and_then(RuntimeValue::as_str)
                .filter(|value| !value.is_empty())
                .map(Continuation::Next)
                .ok_or_else(|| shape(format!("no next cursor at {path}")))
        };
        match self {
            Self::Cursor {
                next_cursor_path,
                has_next_path,
                ..
            } if has_next(has_next_path)? => {
                required(response.pointer(next_cursor_path), next_cursor_path)
            }
            Self::LastItem {
                cursor_path,
                has_next_path,
                ..
            } if has_next(has_next_path)? => required(
                items.last().and_then(|item| item.pointer(cursor_path)),
                cursor_path,
            ),
            Self::Token {
                next_cursor_path, ..
            } => match response.pointer(next_cursor_path) {
                None => Ok(Continuation::End),
                Some(RuntimeValue::String(value)) if value.is_empty() => Ok(Continuation::End),
                Some(value) => required(Some(value), next_cursor_path),
            },
            Self::Cursor { .. }
            | Self::LastItem { .. }
            | Self::Keyset { .. }
            | Self::Snapshot { .. } => Ok(Continuation::End),
        }
    }
}
