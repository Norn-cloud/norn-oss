//! Provider pagination contracts admitted by the common pull engine.

use std::borrow::Cow;
use std::collections::BTreeMap;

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
    /// An RFC 8288 `Link: <…>; rel="next"` response header. Only the cursor
    /// query parameter of a next link on the request's own origin and
    /// resource is read; the link is never followed, so a provider cannot
    /// redirect the pull to another host or resource. The one alias admitted
    /// is the canonical repository path a forge answers
    /// `/repos/{owner}/{repo}/…` with: `/repositories/{id}/…`, same suffix.
    LinkHeader {
        /// Rows per page.
        #[serde(deserialize_with = "whole")]
        size: u32,
        /// Query parameter of the next link carrying the provider cursor.
        cursor_param: String,
        /// Optional link parameter whose `"false"` ends the feed (`results`);
        /// matched case-insensitively, as link parameter names are.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        results_param: Option<String>,
    },
    /// `limit`/`offset` rows; a short page ends the feed.
    Offset {
        /// Rows per page, sent as `limitParam`.
        #[serde(deserialize_with = "whole")]
        page_size: u32,
        /// Query parameter carrying the page size.
        limit_param: String,
        /// Query parameter carrying the zero-based row offset.
        offset_param: String,
    },
    /// Numbered pages; a short page ends the feed.
    Page {
        /// Rows per page, sent as `pageSizeParam`.
        #[serde(deserialize_with = "whole")]
        page_size: u32,
        /// Query parameter carrying the page number.
        page_param: String,
        /// Query parameter carrying the page size.
        page_size_param: String,
        /// The first page's number.
        #[serde(default = "first_page", deserialize_with = "whole")]
        start_page: u32,
    },
}

const fn first_page() -> u32 {
    1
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
    Next(Cow<'a, str>),
    End,
}

/// The response's `Link` header and where its next link must point.
pub(super) struct LinkContext<'a> {
    pub(super) header: Option<&'a str>,
    pub(super) origin: Option<&'a str>,
    pub(super) path: &'a str,
}

impl Paging {
    pub(super) const fn size(&self) -> u32 {
        match self {
            Self::Keyset { size }
            | Self::Cursor { size, .. }
            | Self::LastItem { size, .. }
            | Self::Token { size, .. }
            | Self::LinkHeader { size, .. }
            | Self::Offset {
                page_size: size, ..
            }
            | Self::Page {
                page_size: size, ..
            }
            | Self::Snapshot { size } => *size,
        }
    }

    pub(crate) const fn set_size(&mut self, rows: u32) {
        match self {
            Self::Keyset { size }
            | Self::Cursor { size, .. }
            | Self::LastItem { size, .. }
            | Self::Token { size, .. }
            | Self::LinkHeader { size, .. }
            | Self::Offset {
                page_size: size, ..
            }
            | Self::Page {
                page_size: size, ..
            }
            | Self::Snapshot { size } => *size = rows,
        }
    }

    pub(super) const fn resumable(&self) -> bool {
        !matches!(self, Self::Keyset { .. } | Self::Snapshot { .. })
    }

    pub(super) const fn omit_empty_cursor(&self) -> bool {
        matches!(
            self,
            Self::LastItem { .. } | Self::Token { .. } | Self::LinkHeader { .. }
        )
    }

    /// Query parameters the engine itself sends after the declared query: the
    /// page size and position of numbered paging (`cursor` holds the next
    /// offset or page as text; `null` on the first page) or a `Link` cursor.
    pub(super) fn managed_query(&self, cursor: &Value) -> Vec<(&str, String)> {
        let at = |first: u32| {
            cursor
                .as_str()
                .map_or_else(|| first.to_string(), str::to_owned)
        };
        match self {
            Self::Offset {
                page_size,
                limit_param,
                offset_param,
            } => vec![(limit_param, page_size.to_string()), (offset_param, at(0))],
            Self::Page {
                page_size,
                page_param,
                page_size_param,
                start_page,
            } => vec![
                (page_param, at(*start_page)),
                (page_size_param, page_size.to_string()),
            ],
            Self::LinkHeader { cursor_param, .. } => cursor
                .as_str()
                .filter(|at| !at.is_empty())
                .map(|at| (cursor_param.as_str(), at.to_owned()))
                .into_iter()
                .collect(),
            Self::Keyset { .. }
            | Self::Snapshot { .. }
            | Self::LastItem { .. }
            | Self::Token { .. }
            | Self::Cursor { .. } => Vec::new(),
        }
    }

    /// The position after a full page of `rows` at `cursor`: the next offset
    /// or page number; `None` on overflow or for other paging.
    pub(super) fn next_position(&self, cursor: &Value, rows: usize) -> Option<u64> {
        let at = cursor.as_str().and_then(|at| at.parse::<u64>().ok());
        match self {
            Self::Offset { .. } => at
                .unwrap_or_default()
                .checked_add(u64::try_from(rows).ok()?),
            Self::Page { start_page, .. } => {
                at.unwrap_or_else(|| u64::from(*start_page)).checked_add(1)
            }
            Self::Keyset { .. }
            | Self::Snapshot { .. }
            | Self::LastItem { .. }
            | Self::Token { .. }
            | Self::Cursor { .. }
            | Self::LinkHeader { .. } => None,
        }
    }

    /// Whether the paging's own query parameters are nonblank, distinct and
    /// absent from the declared `query`.
    pub(super) fn parameters_admitted(&self, query: &BTreeMap<String, String>) -> bool {
        let names = self.parameters();
        !matches!(names.as_slice(), [a, b] if a == b)
            && names
                .iter()
                .all(|name| !name.trim().is_empty() && !query.contains_key(*name))
    }

    /// Names the paging declares that must be nonblank and distinct.
    fn parameters(&self) -> Vec<&str> {
        match self {
            Self::LinkHeader { cursor_param, .. } => vec![cursor_param],
            Self::Offset {
                limit_param,
                offset_param,
                ..
            } => vec![limit_param, offset_param],
            Self::Page {
                page_param,
                page_size_param,
                ..
            } => vec![page_param, page_size_param],
            Self::Keyset { .. }
            | Self::Snapshot { .. }
            | Self::LastItem { .. }
            | Self::Token { .. }
            | Self::Cursor { .. } => Vec::new(),
        }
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
            Self::Keyset { .. }
            | Self::Snapshot { .. }
            | Self::LinkHeader { .. }
            | Self::Offset { .. }
            | Self::Page { .. } => Vec::new(),
        }
    }

    pub(super) fn continuation<'a>(
        &self,
        response: &'a RuntimeValue,
        items: &'a [RuntimeValue],
        link: &LinkContext<'_>,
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
                .map(|value| Continuation::Next(Cow::Borrowed(value)))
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
            Self::LinkHeader {
                cursor_param,
                results_param,
                ..
            } => link_cursor(link, cursor_param, results_param.as_deref())
                .map(|next| next.map_or(Continuation::End, |c| Continuation::Next(Cow::Owned(c))))
                .map_err(shape),
            Self::Cursor { .. }
            | Self::LastItem { .. }
            | Self::Keyset { .. }
            | Self::Snapshot { .. }
            | Self::Offset { .. }
            | Self::Page { .. } => Ok(Continuation::End),
        }
    }
}

/// One link-value: its target and its parameters.
type LinkValue<'a> = (&'a str, Vec<(String, String)>);

/// RFC 8288 link-values of a `Link` header: each target and its parameters
/// (names lower-cased, quoted values unescaped).
fn link_values(header: &str) -> Result<Vec<LinkValue<'_>>, String> {
    let separators = [' ', '\t', ','];
    let mut links = Vec::new();
    let mut rest = header.trim_start_matches(separators);
    while !rest.is_empty() {
        let (target, after) = rest
            .strip_prefix('<')
            .and_then(|inner| inner.split_once('>'))
            .ok_or("a Link value is not <target>")?;
        let mut params = Vec::new();
        rest = after.trim_start();
        while let Some(after) = rest.strip_prefix(';') {
            let after = after.trim_start();
            let end = after.find(['=', ';', ',']).unwrap_or(after.len());
            let (name, after) = after.split_at(end);
            let (value, after) = match after.strip_prefix('=').map(str::trim_start) {
                Some(quoted) if quoted.starts_with('"') => quoted_string(quoted)?,
                Some(token) => {
                    let end = token.find([';', ',']).unwrap_or(token.len());
                    let (value, after) = token.split_at(end);
                    (value.trim().to_owned(), after)
                }
                None => (String::new(), after),
            };
            params.push((name.trim().to_ascii_lowercase(), value));
            rest = after.trim_start();
        }
        if !rest.is_empty() && !rest.starts_with(',') {
            return Err("a Link value has trailing text".to_owned());
        }
        links.push((target, params));
        rest = rest.trim_start_matches(separators);
    }
    Ok(links)
}

/// An RFC 9110 quoted string at the start of `text` (opening quote included),
/// unescaped, and the text after it.
fn quoted_string(text: &str) -> Result<(String, &str), String> {
    let mut value = String::new();
    let mut chars = text.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Ok((value, text.get(at.saturating_add(1)..).unwrap_or_default())),
            '\\' => value.extend(chars.next().map(|(_, escaped)| escaped)),
            other => value.push(other),
        }
    }
    Err("a Link parameter has an unterminated quote".to_owned())
}

/// The origin a pull without a bound connection resolves links against: an
/// absolute link never matches it, so only relative links are read.
const UNBOUND_ORIGIN: &str = "http://unbound.invalid";

/// The cursor of a response's next link: `None` when there is no next link
/// (or `results_param` says it is empty). The next link, resolved against the
/// request URL, must keep its origin and path; only its query is read.
fn link_cursor(
    link: &LinkContext<'_>,
    cursor_param: &str,
    results_param: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(header) = link.header else {
        return Ok(None);
    };
    let next = link_values(header)?.into_iter().find(|(_, params)| {
        params.iter().any(|(name, value)| {
            name == "rel"
                && value
                    .split_ascii_whitespace()
                    .any(|rel| rel.eq_ignore_ascii_case("next"))
        })
    });
    let Some((target, params)) = next else {
        return Ok(None);
    };
    if results_param.is_some_and(|results| {
        params.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case(results) && value.eq_ignore_ascii_case("false")
        })
    }) {
        return Ok(None);
    }
    let origin = link.origin.unwrap_or(UNBOUND_ORIGIN).trim_end_matches('/');
    let request = url::Url::parse(&format!("{origin}{}", link.path))
        .map_err(|error| format!("the request URL is invalid: {error}"))?;
    let next = request
        .join(target)
        .map_err(|error| format!("the next link is invalid: {error}"))?;
    if next.origin() != request.origin() {
        return Err(format!(
            "the next link leaves the connection origin: {}",
            next.origin().ascii_serialization()
        ));
    }
    let base = url::Url::parse(origin)
        .map_err(|error| format!("the connection URL is invalid: {error}"))?;
    let fixed = base.path_segments().map_or(0, |segments| {
        segments.filter(|segment| !segment.is_empty()).count()
    });
    if next.path() != request.path() && !repository_alias(&request, &next, fixed) {
        return Err(format!(
            "the next link names another resource: {}",
            next.path()
        ));
    }
    next.query_pairs()
        .find(|(name, _)| name == cursor_param)
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty())
        .map(Some)
        .ok_or_else(|| format!("the next link has no {cursor_param}"))
}

/// Whether `next` names the same repository resource as `request` by its
/// canonical id: `…/repos/{owner}/{repo}/rest` answered as
/// `…/repositories/{digits}/rest`, past the connection's `fixed` base segments.
fn repository_alias(request: &url::Url, next: &url::Url, fixed: usize) -> bool {
    let (Some(asked), Some(named)) = (request.path_segments(), next.path_segments()) else {
        return false;
    };
    let (asked, named): (Vec<&str>, Vec<&str>) = (asked.collect(), named.collect());
    (fixed..asked.len()).any(|at| {
        matches!(
            (asked.get(at..at.saturating_add(3)), named.get(at..at.saturating_add(2))),
            (Some(["repos", owner, repo]), Some(["repositories", id]))
                if !owner.is_empty() && !repo.is_empty()
                    && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
        ) && asked.get(..at) == named.get(..at)
            && asked.get(at.saturating_add(3)..) == named.get(at.saturating_add(2)..)
    })
}
