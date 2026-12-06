//! Typed source-version ordering, mapping-contract binding, exact-decimal
//! template rendering, and `FeedMode::Patch` projection helpers for
//! [`crate::pull`] (`FEED-MODE-1`).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use norn_ir::feed::{FEED_EXTENSION_KEY, FeedDeclaration};
use norn_ir::{RuntimeValue, SourceVersion, VersionKind};
use serde_json::Value;

use crate::pull::{PullError, PullProfile, Row, Watermark};

/// Bind a mapping's `norn.feed/1` declaration onto `profile` before projection
/// and pagination. Omitted connector settings (`None`) adopt the mapping's
/// contract; explicitly declared settings (`Some`) that contradict the mapping
/// refuse closed before the first request.
pub(crate) fn bind_feed_declaration(
    profile: &mut PullProfile,
    declaration: &FeedDeclaration,
) -> Result<(), PullError> {
    for feed in &mut profile.feeds {
        if let Some(contract) = declaration.feeds.get(&feed.dataset) {
            if let Some(explicit) = feed.mode
                && explicit != contract.mode
            {
                return Err(PullError::Profile(format!(
                    "feed {:?} mode {} contradicts mapping norn.feed/1 mode {}",
                    feed.dataset,
                    explicit.as_str(),
                    contract.mode.as_str()
                )));
            }
            if let Some(explicit) = feed.version_kind
                && explicit != contract.version_kind
            {
                return Err(PullError::Profile(format!(
                    "feed {:?} versionKind {} contradicts mapping norn.feed/1 versionKind {}",
                    feed.dataset,
                    explicit.as_str(),
                    contract.version_kind.as_str()
                )));
            }
            feed.mode = Some(contract.mode);
            feed.version_kind = Some(contract.version_kind);
        }
    }
    profile.validate()
}

/// Bind `extensions["norn.feed/1"]` from a mapping artifact's JSON payload when
/// present.
pub(crate) fn bind_mapping_feed_declaration(
    profile: &mut PullProfile,
    mapping_payload: &Value,
) -> Result<(), PullError> {
    let Some(raw) = mapping_payload
        .get("extensions")
        .and_then(|ext| ext.get(FEED_EXTENSION_KEY))
    else {
        return Ok(());
    };
    let declaration: FeedDeclaration = serde_json::from_value(raw.clone())
        .map_err(|e| PullError::Profile(format!("invalid {FEED_EXTENSION_KEY}: {e}")))?;
    bind_feed_declaration(profile, &declaration)
}

/// Update a cursor feed's greatest seen version using typed [`SourceVersion`]
/// ordering.
pub(crate) fn update_greatest_version(
    greatest: &mut Option<String>,
    kind: VersionKind,
    rows: &[Row],
    shape: &impl Fn(String) -> PullError,
) -> Result<(), PullError> {
    let mut best = greatest
        .as_deref()
        .map(|raw| SourceVersion::parse(kind, raw))
        .transpose()
        .map_err(|e| shape(e.to_string()))?;
    for row in rows {
        let cand = SourceVersion::parse(kind, &row.version).map_err(|e| shape(e.to_string()))?;
        let gt = match &best {
            None => true,
            Some(cur) => cand.try_cmp(cur).map_err(|e| shape(e.to_string()))? == Ordering::Greater,
        };
        if gt {
            best = Some(cand);
        }
    }
    if let Some(best) = best {
        *greatest = Some(best.raw().to_owned());
    }
    Ok(())
}

fn cmp_keyset_id(a: &RuntimeValue, b: &RuntimeValue) -> Ordering {
    match (a, b) {
        (RuntimeValue::Number(x), RuntimeValue::Number(y)) => x.cmp(y),
        (RuntimeValue::String(x), RuntimeValue::String(y)) => x.cmp(y),
        _ => serde_json::to_string(a)
            .unwrap_or_default()
            .cmp(&serde_json::to_string(b).unwrap_or_default()),
    }
}

/// Verify monotonic `(version, id)` progression across the saved watermark and
/// every adjacent row in a keyset page, and verify strict typed advance of the
/// page's final position past `current`.
pub(crate) fn check_keyset_order(
    kind: VersionKind,
    current: &Watermark,
    rows: &[Row],
    ids: &[RuntimeValue],
    dataset: &impl Fn() -> String,
) -> Result<(), PullError> {
    let bound = |reason: String| PullError::Bound {
        dataset: dataset(),
        reason,
    };
    let start = if current.version.is_empty() {
        None
    } else {
        Some((
            SourceVersion::parse(kind, &current.version).map_err(|e| bound(e.to_string()))?,
            &current.id,
        ))
    };
    let mut prev = start.clone();
    for (row, id) in rows.iter().zip(ids) {
        let next = SourceVersion::parse(kind, &row.version).map_err(|e| bound(e.to_string()))?;
        if let Some((prev_v, prev_id)) = &prev {
            let ord = next.try_cmp(prev_v).map_err(|e| bound(e.to_string()))?;
            if ord == Ordering::Less
                || (ord == Ordering::Equal && cmp_keyset_id(id, prev_id) == Ordering::Less)
            {
                return Err(bound("the keyset position moved backward".into()));
            }
        }
        prev = Some((next, id));
    }
    if let (Some((start_v, start_id)), Some((last_v, last_id))) = (&start, &prev) {
        let ord = last_v.try_cmp(start_v).map_err(|e| bound(e.to_string()))?;
        if ord == Ordering::Equal && cmp_keyset_id(last_id, start_id) != Ordering::Greater {
            return Err(bound("the keyset position did not advance".into()));
        }
    }
    Ok(())
}

/// Extract and validate one item's source version under `kind`.
pub(crate) fn extract_version(
    item: &RuntimeValue,
    pointer: &str,
    kind: VersionKind,
    shape: &impl Fn(String) -> PullError,
) -> Result<String, PullError> {
    let raw = match kind {
        VersionKind::Uint64 | VersionKind::Int64 => item.pointer(pointer).and_then(scalar_text),
        VersionKind::Lexicographical | VersionKind::Rfc3339 | VersionKind::Opaque => item
            .pointer(pointer)
            .and_then(RuntimeValue::as_str)
            .map(str::to_owned),
    }
    .ok_or_else(|| shape(format!("an item has no version text at {pointer}")))?;
    let parsed = SourceVersion::parse(kind, &raw).map_err(|error| shape(error.to_string()))?;
    Ok(parsed.raw().to_owned())
}

/// Patch-mode projection (`FEED-MODE-1`): absent JSON pointers return `None`,
/// explicit JSON `null` returns `Some(Null)`, and non-null non-scalar values
/// under `text:` fail closed instead of fabricating an explicit clear.
pub(crate) fn project_patch(
    item: &RuntimeValue,
    field: &str,
    pointer: &str,
    shape: &impl Fn(String) -> PullError,
) -> Result<Option<RuntimeValue>, PullError> {
    let Some(ptr) = pointer.strip_prefix("text:") else {
        return Ok(item.pointer(pointer).cloned());
    };
    let Some(value) = item.pointer(ptr) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(RuntimeValue::Null));
    }
    scalar_text(value)
        .map(RuntimeValue::String)
        .map(Some)
        .ok_or_else(|| {
            shape(format!(
                "patch text: field {field:?} at {ptr} must be non-empty text, number, or null"
            ))
        })
}

/// A scalar's text: a string as is, a number as its exact decimal.
pub(crate) fn scalar_text(value: &RuntimeValue) -> Option<String> {
    match value {
        RuntimeValue::String(text) => (!text.is_empty()).then(|| text.clone()),
        RuntimeValue::Number(number) => Some(number.to_string()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

/// Exact-decimal request template tokens for [`crate::pull::Pull::next_request`].
pub(crate) struct Tokens<'t> {
    pub(crate) version: &'t str,
    pub(crate) id: &'t RuntimeValue,
    pub(crate) cursor: &'t Value,
    pub(crate) size: u32,
}

impl Tokens<'_> {
    fn runtime_value(&self, name: &str) -> Option<RuntimeValue> {
        match name {
            "version" => Some(RuntimeValue::String(self.version.to_owned())),
            "id" => Some(self.id.clone()),
            "cursor" => Some(RuntimeValue::from_json(self.cursor.clone()).unwrap_or_default()),
            "size" => Some(RuntimeValue::Number(norn_ir::Decimal::from(self.size))),
            _ => None,
        }
    }

    fn text(&self, name: &str) -> Option<String> {
        if let Some(inner) = name.strip_prefix("json:") {
            return self
                .runtime_value(inner)
                .map(|value| serde_json::to_string(&value).unwrap_or_default());
        }
        self.runtime_value(name).map(|value| match value {
            RuntimeValue::String(text) => text,
            RuntimeValue::Null => String::new(),
            RuntimeValue::Number(number) => number.to_string(),
            RuntimeValue::Bool(_) | RuntimeValue::Array(_) | RuntimeValue::Object(_) => {
                serde_json::to_string(&value).unwrap_or_default()
            }
        })
    }

    fn write_json_str(&self, template: &str, out: &mut String) {
        if let Some(name) = template
            .strip_prefix("{{")
            .and_then(|rest| rest.strip_suffix("}}"))
            .filter(|name| !name.contains("{{") && !name.starts_with("json:"))
            && let Some(value) = self.runtime_value(name)
        {
            out.push_str(&serde_json::to_string(&value).unwrap_or_default());
            return;
        }
        out.push_str(&serde_json::to_string(&self.splice(template)).unwrap_or_default());
    }

    pub(crate) fn splice(&self, template: &str) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some((before, after)) = rest.split_once("{{") {
            out.push_str(before);
            if let Some((text, tail)) = after
                .split_once("}}")
                .and_then(|(name, tail)| Some((self.text(name)?, tail)))
            {
                out.push_str(&text);
                rest = tail;
            } else {
                out.push_str("{{");
                rest = after;
            }
        }
        out.push_str(rest);
        out
    }

    fn write_json(&self, template: &Value, out: &mut String) {
        match template {
            Value::String(text) => self.write_json_str(text, out),
            Value::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    self.write_json(item, out);
                }
                out.push(']');
            }
            Value::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(key).unwrap_or_default());
                    out.push(':');
                    self.write_json(value, out);
                }
                out.push('}');
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {
                out.push_str(&serde_json::to_string(template).unwrap_or_default());
            }
        }
    }

    /// Render a JSON request body preserving both exact decimal keyset IDs and
    /// arbitrary fixed JSON literals (such as `1e100`).
    pub(crate) fn fill_json(&self, template: &Value) -> String {
        let mut out = String::new();
        self.write_json(template, &mut out);
        out
    }
}

/// Whether `decimal` survives the actual Norn IR [`norn_ir::JsonValue`]
/// (`serde_json` binary64) encode/decode round-trip without precision loss.
#[must_use]
pub(crate) fn is_binary64_exact(decimal: norn_ir::Decimal) -> bool {
    let text = decimal.canonical();
    serde_json::from_str::<norn_ir::JsonValue>(&text)
        .ok()
        .and_then(|ir| serde_json::to_string(&ir).ok())
        .and_then(|wire| RuntimeValue::from_json_text(&wire).ok())
        .is_some_and(|rt| rt == RuntimeValue::Number(decimal))
}

fn present_runtime_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RuntimeValue>, D::Error> {
    use serde::Deserialize;
    RuntimeValue::deserialize(deserializer).map(Some)
}

fn present_string<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    use serde::Deserialize;
    String::deserialize(deserializer).map(Some)
}

/// Deserialize a connector feed's `initial` watermark.
///
/// Accepts either `{ "version": ..., "id": ... }` (including explicit `null`,
/// while refusing JSON numbers that lose precision in Norn IR binary64
/// storage) or `{ "version": ..., "idDecimal": "..." }` for exact >53-bit
/// decimal initial IDs that survive IR admission, receipt hashing, and diffing
/// without rounding.
pub(crate) fn deserialize_initial_watermark<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::pull::Watermark, D::Error> {
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct RawInitial {
        version: String,
        #[serde(default, deserialize_with = "present_runtime_value")]
        id: Option<RuntimeValue>,
        #[serde(default, deserialize_with = "present_string")]
        id_decimal: Option<String>,
    }
    let raw = RawInitial::deserialize(deserializer)?;
    let id = match (raw.id, raw.id_decimal) {
        (Some(_), Some(_)) => {
            return Err(serde::de::Error::custom(
                "initial watermark cannot set both id and idDecimal",
            ));
        }
        (None, None) => {
            return Err(serde::de::Error::custom(
                "initial watermark must set id or idDecimal",
            ));
        }
        (None, Some(text)) => {
            let decimal: norn_ir::Decimal = text
                .parse()
                .map_err(|e| serde::de::Error::custom(format!("invalid initial.idDecimal: {e}")))?;
            RuntimeValue::Number(decimal)
        }
        (Some(RuntimeValue::Number(decimal)), None) if !is_binary64_exact(decimal) => {
            return Err(serde::de::Error::custom(format!(
                "initial.id {decimal} exceeds IEEE-754 binary64 IR precision; use initial.idDecimal"
            )));
        }
        (Some(id), None) => id,
    };
    Ok(crate::pull::Watermark {
        version: raw.version,
        id,
    })
}

/// Serialize a connector feed's `initial` watermark, using `idDecimal` when
/// `id` is a decimal that would lose precision in IEEE-754 binary64 IR storage.
pub(crate) fn serialize_initial_watermark<S: serde::Serializer>(
    watermark: &crate::pull::Watermark,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::Serialize;
    match &watermark.id {
        RuntimeValue::Number(decimal) if !is_binary64_exact(*decimal) => {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct DecimalInitial<'a> {
                version: &'a str,
                id_decimal: String,
            }
            DecimalInitial {
                version: &watermark.version,
                id_decimal: decimal.canonical(),
            }
            .serialize(serializer)
        }
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => watermark.serialize(serializer),
    }
}

/// `application/x-www-form-urlencoded` query text, in declared key order.
pub(crate) fn form_urlencoded_pairs(
    query: &BTreeMap<String, String>,
    tokens: &Tokens<'_>,
    omit_empty_cursor: bool,
) -> String {
    let mut out = String::new();
    for (key, template) in query {
        if omit_empty_cursor && tokens.cursor.is_null() && template == "{{cursor}}" {
            continue;
        }
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&crate::uploads::encode(key, false));
        out.push('=');
        out.push_str(&crate::uploads::encode(&tokens.splice(template), false));
    }
    out
}

/// Seal a pulled row as the raw observation (`norn.raw_observation/v1`) the
/// cell's mapping path takes, observed at `extracted_at_ms`. The source's own
/// version is the event identity, so a changed record is a new observation
/// and a re-read of the same version is the same one.
///
/// # Errors
/// A payload that cannot be hashed.
pub fn observation(
    profile: &PullProfile,
    row: &Row,
    extracted_at_ms: u64,
) -> Result<norn_kernel::Observed<RuntimeValue>, String> {
    seal_observation(profile, row, extracted_at_ms, None)
}

pub(crate) fn content_revisions(profile: &PullProfile, dataset: &str) -> bool {
    profile
        .feeds
        .iter()
        .any(|feed| feed.dataset == dataset && feed.version_path.starts_with("content:"))
}

fn revision(
    first: &str,
    digest: &str,
    prior: Option<&RuntimeValue>,
) -> Result<(String, String), String> {
    let Some(prior) = prior else {
        return Ok((first.to_owned(), format!("{first}/{digest}")));
    };
    let field = |key| {
        prior
            .get(key)
            .and_then(RuntimeValue::as_str)
            .ok_or_else(|| format!("retained mutable record is missing {key}"))
    };
    let previous = field("source_version")?;
    if field("payload_digest")? == digest {
        return Ok((previous.to_owned(), field("event_id")?.to_owned()));
    }
    let previous = previous.parse::<u64>().map_err(|e| e.to_string())?;
    let first = first.parse::<u64>().map_err(|e| e.to_string())?;
    let next = previous
        .checked_add(1)
        .ok_or("mutable record revision exhausted")?
        .max(first);
    Ok((next.to_string(), format!("{next}/{digest}")))
}

pub(crate) fn seal_observation(
    profile: &PullProfile,
    row: &Row,
    extracted_at_ms: u64,
    prior: Option<&RuntimeValue>,
) -> Result<norn_kernel::Observed<RuntimeValue>, String> {
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&row.payload).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let version_kind = profile.version_kind(&row.dataset);
    let event_id = if version_kind == VersionKind::Lexicographical {
        row.version.clone()
    } else {
        SourceVersion::parse(version_kind, &row.version)
            .map_err(|e| e.to_string())?
            .canonical_id()
    };
    let (version, event_id) = if content_revisions(profile, &row.dataset) {
        revision(&event_id, &digest, prior)?
    } else {
        (row.version.clone(), event_id)
    };
    let mut input = norn_ir::runtime_object! {
        "contract" => "norn.raw_observation/v1",
        "source" => profile.source.as_str(),
        "source_id" => row.source_id.as_str(),
        "event_id" => event_id.as_str(),
        "source_version" => version.as_str(),
        "pipeline_version" => profile.pipeline.as_str(),
        "kind" => "upsert",
        "extracted_at" => extracted_at_ms,
        "payload" => row.payload.clone(),
        "payload_digest" => digest,
    };
    if let RuntimeValue::Object(map) = &mut input {
        if profile.feed_mode(&row.dataset) == norn_ir::FeedMode::Patch {
            map.insert(
                "feed_mode".to_owned(),
                RuntimeValue::String(norn_ir::FeedMode::Patch.as_str().to_owned()),
            );
        }
        if version_kind != VersionKind::Lexicographical {
            map.insert(
                "version_kind".to_owned(),
                RuntimeValue::String(version_kind.as_str().to_owned()),
            );
        }
    }
    Ok(norn_kernel::Observed {
        id: norn_kernel::ObservationId(format!(
            "{}/{}/{}@{event_id}",
            profile.source, row.dataset, row.source_id
        )),
        provenance: norn_kernel::Provenance {
            source: profile.source.clone(),
            source_id: row.source_id.clone(),
            mapping_version: profile.pipeline.clone(),
            observed_at: norn_kernel::LogicalTime::from_millis(extracted_at_ms),
        },
        input,
    })
}
