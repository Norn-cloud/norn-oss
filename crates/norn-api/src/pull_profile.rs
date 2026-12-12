//! Load both connector extension spellings into one executable feed profile.

use std::collections::BTreeMap;

use norn_ir::{FeedMode, RuntimeValue};
use serde::Deserialize;
use serde_json::Value;

use super::{Feed, PULL_EXTENSION_KEY, Paging, PullError, PullProfile, Row};
use crate::pull_feed::{extract_version, project_patch, scalar_text};

/// A page's rows and their exact keyset ids.
type Page = (Vec<Row>, Vec<RuntimeValue>);

pub(super) fn project_page(
    feed: &Feed,
    items: &[RuntimeValue],
    response: &RuntimeValue,
    snapshot_version: u64,
) -> Result<Page, PullError> {
    let shape = |reason: String| PullError::Shape {
        dataset: feed.dataset.clone(),
        reason,
    };
    let mode = feed.effective_mode();
    let version_kind = feed.effective_version_kind();
    let mut rows = Vec::with_capacity(items.len());
    let mut ids = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let address;
        let id = if feed.id_path == "address:" && matches!(feed.paging, Paging::Snapshot { .. }) {
            address = RuntimeValue::String(snapshot_address(feed, response, index));
            &address
        } else {
            item.pointer(&feed.id_path)
                .ok_or_else(|| shape(format!("an item has no id at {}", feed.id_path)))?
        };
        let source_id = scalar_text(id).ok_or_else(|| {
            shape(format!(
                "the id at {} is not text or a number",
                feed.id_path
            ))
        })?;
        let version = if matches!(feed.paging, Paging::Snapshot { .. }) {
            snapshot_version.to_string()
        } else {
            extract_version(item, ordering_pointer(feed), version_kind, &shape)?
        };
        let mut payload = BTreeMap::new();
        for (field, pointer) in &feed.fields {
            if pointer == "source-id:" {
                payload.insert(field.clone(), RuntimeValue::String(source_id.clone()));
                continue;
            }
            match mode {
                FeedMode::FullSnapshot => {
                    payload.insert(field.clone(), project(item, pointer, index, &shape)?);
                }
                FeedMode::Patch => match pointer.split_once(':') {
                    Some(("literal" | "json" | "digest" | "index" | "epoch-ms" | "param", _)) => {
                        payload.insert(field.clone(), project(item, pointer, index, &shape)?);
                    }
                    _ => {
                        if let Some(value) = project_patch(item, field, pointer, &shape)? {
                            payload.insert(field.clone(), value);
                        }
                    }
                },
            }
        }
        ids.push(exact_keyset_id(id));
        rows.push(Row {
            dataset: feed.dataset.clone(),
            source_id,
            version,
            payload: RuntimeValue::Object(payload),
        });
    }
    Ok((rows, ids))
}

/// A Sheets values response carries its resolved A1 range even for a named
/// range. Use its absolute row so overlapping reads agree on the same row.
fn snapshot_address(feed: &Feed, response: &RuntimeValue, index: usize) -> String {
    if let Some((book, _)) = feed.request.path.rsplit_once("/values/")
        && let Some(range) = response.get("range").and_then(RuntimeValue::as_str)
        && let Some((sheet, cells)) = range.rsplit_once('!')
    {
        let start = cells.split(':').next().unwrap_or(cells);
        let digits = start.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '$');
        let first = if digits.is_empty() {
            Some(1)
        } else {
            digits.parse::<usize>().ok()
        };
        if let Some(row) = first.and_then(|n| n.checked_add(index)) {
            let sheet = sheet
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .unwrap_or(sheet);
            return format!("{book}/{}!{row}", sheet.replace("''", "'"));
        }
    }
    format!("{}#{}", feed.request.path, index.saturating_add(1))
}

/// One field of an item: the value at its pointer (`null` when absent), or,
/// for a `text:` pointer, that scalar's text (a source's numeric id becomes
/// the text identity a source schema declares).
fn project(
    item: &RuntimeValue,
    pointer: &str,
    index: usize,
    shape: &impl Fn(String) -> PullError,
) -> Result<RuntimeValue, PullError> {
    Ok(match pointer.split_once(':') {
        Some(("text", at)) => item
            .pointer(at)
            .and_then(scalar_text)
            .map_or(RuntimeValue::Null, RuntimeValue::String),
        Some(("literal", value)) => RuntimeValue::String(value.to_owned()),
        Some(("json", at)) => {
            let value = item
                .pointer(at)
                .ok_or_else(|| shape(format!("no JSON value at {at}")))?;
            RuntimeValue::String(
                serde_json::to_string(value).map_err(|error| shape(error.to_string()))?,
            )
        }
        Some(("digest", at)) => {
            let value = item
                .pointer(at)
                .ok_or_else(|| shape(format!("no value to digest at {at}")))?;
            let canonical = norn_ir::canonical::canonical_json_of(value)
                .map_err(|error| shape(error.to_string()))?;
            RuntimeValue::String(crate::uploads::sha256_hex(&canonical))
        }
        Some(("index", "")) => RuntimeValue::Number(norn_ir::Decimal::from(
            u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1),
        )),
        Some(("epoch-ms", at)) => {
            let seconds = item
                .pointer(at)
                .and_then(scalar_text)
                .ok_or_else(|| shape(format!("no Unix time at {at}")))?;
            let (whole, fraction) = seconds.split_once('.').unwrap_or((&seconds, ""));
            let millis = whole
                .parse::<u64>()
                .map_err(|error| shape(error.to_string()))?
                .saturating_mul(1_000);
            let fraction = format!("{fraction:0<3}");
            let part = fraction
                .get(..3)
                .and_then(|f| f.parse::<u64>().ok())
                .ok_or_else(|| shape(format!("invalid Unix time at {at}")))?;
            RuntimeValue::Number(norn_ir::Decimal::from(millis.saturating_add(part)))
        }
        Some(("param", name)) => return Err(shape(format!("unbound connector parameter {name}"))),
        Some(_) | None => item.pointer(pointer).cloned().unwrap_or_default(),
    })
}

/// Exact keyset id preserved as [`RuntimeValue`] (exact decimal or string).
fn exact_keyset_id(value: &RuntimeValue) -> RuntimeValue {
    match value {
        RuntimeValue::Number(number) => RuntimeValue::Number(*number),
        RuntimeValue::String(text) => RuntimeValue::String(text.clone()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => RuntimeValue::Null,
    }
}

const POLL: &str = norn_ir::connector::CONNECTOR_POLL_EXTENSION_KEY;

impl PullProfile {
    /// Parse the executable profile carried by a decoded connector.
    ///
    /// # Errors
    /// The extension is malformed or lacks version and cursor semantics.
    pub fn from_connector(payload: &Value) -> Result<Option<Self>, PullError> {
        let encoded = serde_json::to_string(payload)
            .map_err(|error| PullError::Profile(error.to_string()))?;
        Self::from_connector_json(&encoded)
    }

    /// Parse a retained connector without rounding an exact decimal id.
    ///
    /// # Errors
    /// The extension is malformed or lacks version and cursor semantics.
    pub fn from_connector_json(payload_json: &str) -> Result<Option<Self>, PullError> {
        #[derive(Deserialize)]
        struct RawPayload<'a> {
            #[serde(borrow, default)]
            extensions: Option<BTreeMap<String, &'a serde_json::value::RawValue>>,
        }
        #[derive(Deserialize)]
        struct PollProbe {
            #[serde(default)]
            source: Option<Value>,
            #[serde(default)]
            pipeline: Option<Value>,
        }
        let payload: RawPayload<'_> = serde_json::from_str(payload_json)
            .map_err(|error| PullError::Profile(error.to_string()))?;
        let Some(extensions) = payload.extensions else {
            return Ok(None);
        };
        let (raw, is_poll) = match (extensions.get(PULL_EXTENSION_KEY), extensions.get(POLL)) {
            (Some(pull), _) => (pull, false),
            (None, Some(poll)) => (poll, true),
            (None, None) => return Ok(None),
        };
        if is_poll
            && let Ok(probe) = serde_json::from_str::<PollProbe>(raw.get())
            && probe.source.is_none()
            && probe.pipeline.is_none()
        {
            return Ok(None);
        }
        let profile: Self = serde_json::from_str(raw.get()).map_err(|error| {
            PullError::Profile(format!(
                "the connector needs a source, pipeline and executable feeds: {error}"
            ))
        })?;
        profile.validate()?;
        Ok(Some(profile))
    }
}

fn ordering_pointer(feed: &Feed) -> &str {
    match feed.paging {
        Paging::Cursor { .. }
        | Paging::Token { .. }
        | Paging::LastItem { .. }
        | Paging::LinkHeader { .. }
        | Paging::Offset { .. }
        | Paging::Page { .. } => feed
            .version_path
            .strip_prefix("content:")
            .unwrap_or(&feed.version_path),
        Paging::Keyset { .. } | Paging::Snapshot { .. } => &feed.version_path,
    }
}

pub(super) fn validate_pointers(feed: &Feed) -> Result<(), PullError> {
    if feed.version_path.starts_with("content:")
        && feed.effective_version_kind() != norn_ir::VersionKind::Uint64
    {
        return Err(PullError::Profile(format!(
            "{}: content revisions require uint64",
            feed.dataset
        )));
    }
    let mut pointers = vec![feed.items_path.as_str()];
    if !(matches!(feed.paging, Paging::Snapshot { .. }) && feed.id_path == "address:") {
        pointers.push(feed.id_path.as_str());
    }
    if !matches!(feed.paging, Paging::Snapshot { .. }) {
        pointers.push(ordering_pointer(feed));
    }
    pointers.extend(feed.paging.pointers());
    for value in feed.fields.values() {
        if value == "source-id:" {
            continue;
        }
        let pointer = match value.split_once(':') {
            Some(("literal" | "param" | "index", _)) => continue,
            Some(("text" | "json" | "digest" | "epoch-ms", pointer)) => pointer,
            Some(_) | None => value,
        };
        pointers.push(pointer);
    }
    if let Some(pointer) = pointers
        .into_iter()
        .find(|pointer| !pointer.is_empty() && !pointer.starts_with('/'))
    {
        return Err(PullError::Profile(format!(
            "{}: {pointer} is not a JSON pointer",
            feed.dataset
        )));
    }
    Ok(())
}
