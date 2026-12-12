//! Localized label catalog read route (`GET /v1/labels?locale=<bcp47>`, `LEXICON-1`).
//!
//! Resolves layered (`base < industry < tenant`) `ArtifactKind::Labels` catalogs
//! from the installed definitions at the active (or requested) version, computes
//! RTL direction metadata and a deterministic `ETag` keyed by
//! `(definitionsVersion, locale)` over the canonically cased locale, and enforces fail-closed
//! [`Operation::ReadDefinitions`](crate::authz::Operation::ReadDefinitions)
//! authorization and scope admission before store access.

use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_ir::{
    GlossaryMode, LabelCatalogRoot, LabelReview, LabelTarget, PluralForms,
    labels::{is_valid_locale_tag, resolve, resolve_glossary},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::host::DevHost;
use crate::refusal::Refusal;
use crate::routes::admit_definition_read;

/// Canonical HTTP path for the resolved label catalog route.
pub const LABELS_PATH: &str = "/v1/labels";

const RTL_PRIMARY_SUBTAGS: [&str; 12] = [
    "ar", "dv", "fa", "he", "ku", "ps", "sd", "syc", "syr", "ug", "ur", "yi",
];

/// Query parameters for `GET /v1/labels`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct LabelsQuery {
    /// Required organization identifier.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Required environment identifier.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    /// Required BCP 47 locale tag (for example `"en"` or `"ar-EG"`).
    #[serde(default)]
    #[param(required = true, nullable = false)]
    pub locale: String,
    /// Optional retained definitions version; absent selects the active revision.
    #[param(nullable = false)]
    pub version: Option<u64>,
}

/// Review state of one resolved localized label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NornLabelReview {
    /// Proposed (for example machine-translated) and not yet reviewed by a person.
    NeedsReview,
    /// Reviewed by a person.
    Reviewed,
}

impl From<LabelReview> for NornLabelReview {
    fn from(value: LabelReview) -> Self {
        match value {
            LabelReview::NeedsReview => Self::NeedsReview,
            LabelReview::Reviewed => Self::Reviewed,
        }
    }
}

/// One resolved localized label entry for the requested locale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornResolvedLabel {
    /// Human-readable label text in the resolved locale.
    pub label: String,
    /// Optional longer description in the resolved locale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Review status of this localized entry.
    pub review: NornLabelReview,
    /// Alternative search/taxonomy aliases for this target in the resolved locale.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// 6-form CLDR cardinal plural templates (`zero`, `one`, `two`, `few`, `many`, `other`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plural: BTreeMap<String, String>,
}

/// One active glossary lock resolved for the requested locale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornGlossaryLock {
    /// Source reference term.
    pub term: String,
    /// Lock kind (`"do_not_translate"` or `"fixed"`).
    pub kind: String,
    /// Locked rendering for the requested locale (the term itself for `do_not_translate`,
    /// or the fixed locale translation when specified).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    /// Whether glossary matching is case-sensitive.
    pub case_sensitive: bool,
}

/// Resolved layered label catalog returned by `GET /v1/labels?locale=<bcp47>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornLabelsCatalog {
    /// Definitions version from which this label catalog was resolved.
    pub definitions_version: u64,
    /// Requested BCP 47 locale tag in canonical case (`ar-EG`, `zh-Hant-TW`).
    pub locale: String,
    /// Text direction for this locale (`"rtl"` or `"ltr"`).
    pub direction: String,
    /// Whether this locale renders right-to-left.
    pub rtl: bool,
    /// Strong HTTP `ETag` keyed deterministically by `(definitionsVersion, locale)`.
    pub etag: String,
    /// Resolved definition labels keyed by canonical `LabelTarget::key()`.
    pub entries: BTreeMap<String, NornResolvedLabel>,
    /// Resolved inline UI strings keyed by `<namespace>/<contentHash>`.
    pub ui_strings: BTreeMap<String, NornResolvedLabel>,
    /// Active glossary locks for this catalog.
    pub glossary: Vec<NornGlossaryLock>,
    /// Union of required BCP 47 locale tags declared across installed layers.
    pub required_locales: Vec<String>,
}

/// Compute the deterministic strong HTTP `ETag` for `(definitions_version, locale)`.
///
/// The locale is canonically cased first, so every spelling of one tag maps to
/// one `ETag` and one response body.
#[must_use]
pub fn labels_etag(definitions_version: u64, locale: &str) -> String {
    format!(
        "\"labels-v{definitions_version}-{}\"",
        canonical_locale(locale)
    )
}

/// BCP 47 canonical case: language and extensions lower case, a four-letter
/// script title case, and a two-letter region upper case.
#[must_use]
pub fn canonical_locale(locale: &str) -> String {
    let mut singleton_seen = false;
    let mut parts = Vec::new();
    for (index, subtag) in locale.trim().split('-').enumerate() {
        let lower = subtag.to_ascii_lowercase();
        singleton_seen |= index > 0 && lower.len() == 1;
        let alphabetic = lower.bytes().all(|byte| byte.is_ascii_alphabetic());
        let part = if index == 0 || singleton_seen || !alphabetic {
            lower
        } else if lower.len() == 2 {
            lower.to_ascii_uppercase()
        } else if let (4, Some((head, tail))) = (lower.len(), lower.split_at_checked(1)) {
            format!("{}{tail}", head.to_ascii_uppercase())
        } else {
            lower
        };
        parts.push(part);
    }
    parts.join("-")
}

/// Whether an HTTP `If-None-Match` header value matches `etag` (RFC 9110 weak comparison).
#[must_use]
pub fn etag_matches(if_none_match: Option<&str>, etag: &str) -> bool {
    let Some(header) = if_none_match else {
        return false;
    };
    if header.trim() == "*" {
        return true;
    }
    let expected = strip_weak(etag.trim());
    let mut start = 0;
    let mut quoted = false;
    for (index, byte) in header.bytes().enumerate() {
        if byte == b'"' {
            quoted = !quoted;
        } else if byte == b',' && !quoted {
            if matches_etag(&header[start..index], expected) {
                return true;
            }
            start = index + 1;
        }
    }
    matches_etag(&header[start..], expected)
}

fn matches_etag(candidate: &str, expected: &str) -> bool {
    let trimmed = candidate.trim();
    trimmed != "*" && strip_weak(trimmed) == expected
}

fn strip_weak(tag: &str) -> &str {
    tag.strip_prefix("W/")
        .or_else(|| tag.strip_prefix("w/"))
        .unwrap_or(tag)
}

/// Whether `locale` has a right-to-left primary language subtag.
#[must_use]
pub fn is_rtl_locale(locale: &str) -> bool {
    let primary = locale.split(['-', '_']).next().unwrap_or_default();
    RTL_PRIMARY_SUBTAGS
        .iter()
        .any(|rtl| primary.eq_ignore_ascii_case(rtl))
}

/// Resolve the active (or requested) definitions' layered label catalogs for one
/// BCP 47 locale (`GET /v1/labels?locale=<bcp47>`).
///
/// # Errors
/// Missing/mismatched scope or denied `Operation::ReadDefinitions` authority (403),
/// missing/invalid BCP 47 `locale` (400), absent definitions version (404), or host failure (500).
#[utoipa::path(
    get,
    path = "/v1/labels",
    operation_id = "get_labels_catalog",
    params(LabelsQuery),
    responses(
        (status = 200, description = "The resolved layered label catalog for the requested BCP 47 locale.", body = NornLabelsCatalog),
        (status = 304, description = "Not Modified: caller's `If-None-Match` matches the deterministic `(definitionsVersion, locale)` ETag."),
        (status = 400, description = "The request was refused as invalid (`labels.invalid_locale` or malformed query).", body = Refusal),
        (status = 403, description = "The request was refused: missing/foreign scope or denied `ReadDefinitions` authority.", body = Refusal),
        (status = 404, description = "The request was refused (`defs.version_not_found`): no definitions installed for the requested version.", body = Refusal),
        (status = 500, description = "The request was refused: host failure.", body = Refusal)
    )
)]
pub fn get_labels<E: SqlEngine>(
    host: &DevHost<E>,
    query: &LabelsQuery,
    actor: Option<&str>,
) -> Result<NornLabelsCatalog, Refusal> {
    let _epoch = admit_definition_read(
        host,
        query.org_id.as_deref(),
        query.environment_id.as_deref(),
        actor,
    )?;
    let locale = canonical_locale(&query.locale);
    if locale.is_empty() || !is_valid_locale_tag(&locale) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "labels.invalid_locale",
            "locale must be a valid BCP 47 language tag",
            "pass ?locale=<bcp47>, for example ?locale=en or ?locale=ar-EG",
        ));
    }
    let installed = host
        .cell()?
        .store()
        .read()
        .installed_definitions(query.version)
        .map_err(Refusal::host)?
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "defs.version_not_found",
                "no such definitions version",
                "the requested version has never been installed",
            )
        })?;
    resolve_from_canonical_set(installed.version, &installed.canonical_set, &locale)
}

/// Pure resolver over a retained `canonical_set` JSON array, shared by live
/// routes and unit tests.
///
/// # Errors
/// Returns a host refusal if `canonical_set` is not a JSON array of envelope
/// objects, or if a `labels` envelope has a missing or malformed payload.
pub(crate) fn resolve_from_canonical_set(
    definitions_version: u64,
    canonical_set: &str,
    locale: &str,
) -> Result<NornLabelsCatalog, Refusal> {
    let locale = canonical_locale(locale);
    let locale = locale.as_str();
    let envelopes: Vec<Value> = serde_json::from_str(canonical_set).map_err(Refusal::host)?;
    let mut layers: Vec<(u8, String, String, LabelCatalogRoot)> = Vec::new();
    for (index, env) in envelopes.into_iter().enumerate() {
        let Value::Object(mut obj) = env else {
            return Err(Refusal::host(format!(
                "installed definitions entry {index} is not an envelope object"
            )));
        };
        if obj.get("kind").and_then(Value::as_str) != Some("labels") {
            continue;
        }
        let payload = obj
            .remove("payload")
            .ok_or_else(|| Refusal::host(format!("labels envelope {index} has no payload")))?;
        let root = serde_json::from_value::<LabelCatalogRoot>(payload).map_err(|error| {
            Refusal::host(format!(
                "labels envelope {index} payload is malformed: {error}"
            ))
        })?;
        let artifact_id = obj
            .get("artifactId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let version = obj
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let rank = root.layer_rank();
        layers.push((rank, artifact_id, version, root));
    }
    layers.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
    let roots: Vec<&LabelCatalogRoot> = layers.iter().map(|(_, _, _, root)| root).collect();
    let resolved = resolve(roots.iter().copied());
    let glossary_locks = resolve_glossary(roots.iter().copied());

    let mut required_seen = BTreeSet::new();
    let mut required_locales = Vec::new();
    for root in &roots {
        for tag in &root.required_locales {
            if required_seen.insert(tag.to_ascii_lowercase()) {
                required_locales.push(tag.clone());
            }
        }
    }

    let primary = locale.split('-').next().unwrap_or(locale);
    let mut entries = BTreeMap::new();
    let mut ui_strings = BTreeMap::new();
    for (target, by_locale) in resolved {
        let Some(matched) = select_locale(&by_locale, locale, primary) else {
            continue;
        };
        let entry = NornResolvedLabel {
            label: matched.label.clone(),
            description: matched.description.clone(),
            review: NornLabelReview::from(matched.review),
            aliases: matched.aliases.clone(),
            plural: matched
                .plural
                .as_ref()
                .map_or_else(BTreeMap::new, plural_to_map),
        };
        if let LabelTarget::UiString {
            namespace,
            content_hash,
        } = &target
        {
            ui_strings.insert(format!("{namespace}/{content_hash}"), entry);
        } else {
            entries.insert(target.key(), entry);
        }
    }

    let glossary = glossary_locks
        .into_iter()
        .map(|lock| match lock.mode {
            GlossaryMode::DoNotTranslate => NornGlossaryLock {
                translation: Some(lock.term.clone()),
                term: lock.term,
                kind: "do_not_translate".to_owned(),
                case_sensitive: lock.case_sensitive,
            },
            GlossaryMode::Fixed { by_locale } => {
                let translation = select_locale(&by_locale, locale, primary).cloned();
                NornGlossaryLock {
                    term: lock.term,
                    kind: "fixed".to_owned(),
                    translation,
                    case_sensitive: lock.case_sensitive,
                }
            }
        })
        .collect();

    let rtl = is_rtl_locale(locale);
    Ok(NornLabelsCatalog {
        definitions_version,
        locale: locale.to_owned(),
        direction: if rtl {
            "rtl".to_owned()
        } else {
            "ltr".to_owned()
        },
        rtl,
        etag: labels_etag(definitions_version, locale),
        entries,
        ui_strings,
        glossary,
        required_locales,
    })
}

fn select_locale<'a, V>(
    map: &'a BTreeMap<String, V>,
    locale: &str,
    primary: &str,
) -> Option<&'a V> {
    if let Some(exact) = map.get(locale) {
        return Some(exact);
    }
    let mut primary_match = None;
    for (tag, value) in map {
        if tag.eq_ignore_ascii_case(locale) {
            return Some(value);
        }
        if primary_match.is_none() && tag.eq_ignore_ascii_case(primary) {
            primary_match = Some(value);
        }
    }
    primary_match
}

fn plural_to_map(forms: &PluralForms) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (key, value) in [
        ("zero", &forms.numbered.zero),
        ("one", &forms.numbered.one),
        ("two", &forms.numbered.two),
        ("few", &forms.remaining.few),
        ("many", &forms.remaining.many),
        ("other", &forms.remaining.other),
    ] {
        if let Some(text) = value {
            map.insert(key.to_owned(), text.clone());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    const LAYERS: &str = include_str!("../tests/fixtures/labels_layers.json");

    #[test]
    fn layers_resolve_per_canonical_locale_and_malformed_payloads_are_refused() {
        let fixture: Value = serde_json::from_str(LAYERS).unwrap();
        let set = fixture["canonicalSet"].to_string();
        for (asked, locale, cached, matched) in [
            ("ar-eg", "ar-EG", "W/\"labels-v7-ar-EG\", \"x\"", true),
            ("EN", "en", "*", true),
            ("ar-EG", "ar-EG", "\"unrelated,*,opaque\"", false),
            (
                "ar-EG",
                "ar-EG",
                "\"unrelated,*,opaque\", W/\"labels-v7-ar-EG\"",
                true,
            ),
            (
                "zh-hant-tw",
                "zh-Hant-TW",
                "\"labels-v7-zh-hant-tw\"",
                false,
            ),
        ] {
            let catalog = super::resolve_from_canonical_set(7, &set, asked).unwrap();
            let resolved = serde_json::to_value(&catalog).unwrap();
            for (pointer, expected) in fixture["probes"][locale].as_object().unwrap() {
                let actual = resolved.pointer(pointer).unwrap_or(&Value::Null);
                assert_eq!(actual, expected, "{asked} {pointer}");
            }
            assert_eq!(super::etag_matches(Some(cached), &catalog.etag), matched);
        }
        let mut reversed = fixture["canonicalSet"].as_array().unwrap().clone();
        reversed.reverse();
        assert_eq!(
            super::resolve_from_canonical_set(
                7,
                &serde_json::to_string(&reversed).unwrap(),
                "ar-EG"
            )
            .unwrap(),
            super::resolve_from_canonical_set(7, &set, "ar-EG").unwrap()
        );
        for malformed in fixture["malformed"].as_array().unwrap() {
            let set = malformed.as_str().unwrap();
            assert!(
                super::resolve_from_canonical_set(7, set, "en").is_err(),
                "{set}"
            );
        }
    }
}
