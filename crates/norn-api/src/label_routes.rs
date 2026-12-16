#![doc = " Localized label catalog read route (`GET /v1/labels?locale=<bcp47>`, `LEXICON-1`)."]
#![doc = ""]
#![doc = " Resolves layered (`base < industry < tenant`) `ArtifactKind::Labels` catalogs"]
#![doc = " from the installed definitions at the active (or requested) version, computes"]
#![doc = " RTL direction metadata and a deterministic `ETag` keyed by"]
#![doc = " `(definitionsVersion, locale)` over the canonically cased locale, and enforces fail-closed"]
#![doc = " [`Operation::ReadDefinitions`](crate::authz::Operation::ReadDefinitions)"]
#![doc = " authorization and scope admission before store access."]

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

#[doc = " Canonical HTTP path for the resolved label catalog route."]
pub const LABELS_PATH: &str = "/v1/labels";

const RTL_PRIMARY_SUBTAGS: [&str; 12] = [
    "ar", "dv", "fa", "he", "ku", "ps", "sd", "syc", "syr", "ug", "ur", "yi",
];

#[doc = " Query parameters for `GET /v1/labels`."]
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct LabelsQuery {
    #[doc = " Required organization identifier."]
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    #[doc = " Required environment identifier."]
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    #[doc = " Required BCP 47 locale tag (for example `\"en\"` or `\"ar-EG\"`)."]
    #[serde(default)]
    #[param(required = true, nullable = false)]
    pub locale: String,
    #[doc = " Optional retained definitions version; absent selects the active revision."]
    #[param(nullable = false)]
    pub version: Option<u64>,
}

#[doc = " Review state of one resolved localized label."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NornLabelReview {
    #[doc = " Proposed (for example machine-translated) and not yet reviewed by a person."]
    NeedsReview,
    #[doc = " Reviewed by a person."]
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

#[doc = " One resolved localized label entry for the requested locale."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornResolvedLabel {
    #[doc = " Human-readable label text in the resolved locale."]
    pub label: String,
    #[doc = " Optional longer description in the resolved locale."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[doc = " Review status of this localized entry."]
    pub review: NornLabelReview,
    #[doc = " Alternative search/taxonomy aliases for this target in the resolved locale."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[doc = " 6-form CLDR cardinal plural templates (`zero`, `one`, `two`, `few`, `many`, `other`)."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plural: BTreeMap<String, String>,
}

#[doc = " One active glossary lock resolved for the requested locale."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornGlossaryLock {
    #[doc = " Source reference term."]
    pub term: String,
    #[doc = " Lock kind (`\"do_not_translate\"` or `\"fixed\"`)."]
    pub kind: String,
    #[doc = " Locked rendering for the requested locale (the term itself for `do_not_translate`,"]
    #[doc = " or the fixed locale translation when specified)."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[doc = " Whether glossary matching is case-sensitive."]
    pub case_sensitive: bool,
}

#[doc = " Resolved layered label catalog returned by `GET /v1/labels?locale=<bcp47>`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornLabelsCatalog {
    #[doc = " Definitions version from which this label catalog was resolved."]
    pub definitions_version: u64,
    #[doc = " Requested BCP 47 locale tag in canonical case (`ar-EG`, `zh-Hant-TW`)."]
    pub locale: String,
    #[doc = " Text direction for this locale (`\"rtl\"` or `\"ltr\"`)."]
    pub direction: String,
    #[doc = " Whether this locale renders right-to-left."]
    pub rtl: bool,
    #[doc = " Strong HTTP `ETag` keyed deterministically by `(definitionsVersion, locale)`."]
    pub etag: String,
    #[doc = " Resolved definition labels keyed by canonical `LabelTarget::key()`."]
    pub entries: BTreeMap<String, NornResolvedLabel>,
    #[doc = " Resolved inline UI strings keyed by `<namespace>/<contentHash>`."]
    pub ui_strings: BTreeMap<String, NornResolvedLabel>,
    #[doc = " Active glossary locks for this catalog."]
    pub glossary: Vec<NornGlossaryLock>,
    #[doc = " Union of required BCP 47 locale tags declared across installed layers."]
    pub required_locales: Vec<String>,
}

#[doc = " Compute the deterministic strong HTTP `ETag` for `(definitions_version, locale)`."]
#[doc = ""]
#[doc = " The locale is canonically cased first, so every spelling of one tag maps to"]
#[doc = " one `ETag` and one response body."]
#[must_use]
pub fn labels_etag(definitions_version: u64, locale: &str) -> String {
    format!(
        "\"labels-v{definitions_version}-{}\"",
        canonical_locale(locale)
    )
}

#[doc = " BCP 47 canonical case: language and extensions lower case, a four-letter"]
#[doc = " script title case, and a two-letter region upper case."]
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

#[doc = " Whether an HTTP `If-None-Match` header value matches `etag` (RFC 9110 weak comparison)."]
#[must_use]
pub fn etag_matches(if_none_match: Option<&str>, etag: &str) -> bool {
    let Some(header) = if_none_match else {
        return false;
    };
    if header.trim() == "*" {
        return true;
    }
    let expected = strip_weak(etag.trim());
    let mut quoted = false;
    header
        .split(|ch| {
            if ch == '"' {
                quoted = !quoted;
            }
            ch == ',' && !quoted
        })
        .any(|candidate| matches_etag(candidate, expected))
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

#[doc = " Whether `locale` has a right-to-left primary language subtag."]
#[must_use]
pub fn is_rtl_locale(locale: &str) -> bool {
    let primary = locale.split(['-', '_']).next().unwrap_or_default();
    RTL_PRIMARY_SUBTAGS
        .iter()
        .any(|rtl| primary.eq_ignore_ascii_case(rtl))
}

#[doc = " Version-independent resolved labels for one canonical BCP 47 locale,"]
#[doc = " shared across all tenants running the same content-addressed pack."]
#[derive(Debug, Clone)]
pub(crate) struct ResolvedLabelsTemplate {
    pub(crate) locale: String,
    pub(crate) direction: String,
    pub(crate) rtl: bool,
    pub(crate) entries: BTreeMap<String, NornResolvedLabel>,
    pub(crate) ui_strings: BTreeMap<String, NornResolvedLabel>,
    pub(crate) glossary: Vec<NornGlossaryLock>,
    pub(crate) required_locales: Vec<String>,
}

impl ResolvedLabelsTemplate {
    pub(crate) fn materialize(&self, definitions_version: u64) -> NornLabelsCatalog {
        NornLabelsCatalog {
            definitions_version,
            locale: self.locale.clone(),
            direction: self.direction.clone(),
            rtl: self.rtl,
            etag: labels_etag(definitions_version, &self.locale),
            entries: self.entries.clone(),
            ui_strings: self.ui_strings.clone(),
            glossary: self.glossary.clone(),
            required_locales: self.required_locales.clone(),
        }
    }
}

#[doc = " Outcome of a conditional `GET /v1/labels` lookup that short-circuits"]
#[doc = " `304 Not Modified` before reading or parsing `canonical_set`."]
#[derive(Debug, Clone)]
pub enum LabelsOutcome {
    #[doc = " Request's `If-None-Match` matched the deterministic `(version, locale)` `ETag`."]
    NotModified {
        #[doc = " Strong HTTP `ETag` header value."]
        etag: String,
    },
    #[doc = " Full resolved label catalog for a `200 OK` response."]
    Catalog(NornLabelsCatalog),
}

fn version_not_found() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "defs.version_not_found",
        "no such definitions version",
        "the requested version has never been installed",
    )
}

#[doc = " Conditional variant of [`get_labels`] that checks `If-None-Match` against"]
#[doc = " lightweight active-definitions metadata (`version`, `receipt_sha256`) BEFORE"]
#[doc = " reading or parsing `canonical_set`, and reuses pack-shared per-locale label"]
#[doc = " caches on `200 OK`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Same refusals as [`get_labels`]."]
pub fn get_labels_conditional<E: SqlEngine>(
    host: &DevHost<E>,
    query: &LabelsQuery,
    actor: Option<&str>,
    if_none_match: Option<&str>,
) -> Result<LabelsOutcome, Refusal> {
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
    let cell = host.cell()?;
    let reader = cell.owner().read();
    let active_identity = reader
        .active_definitions_identity()
        .map_err(Refusal::host)?;
    if let Some((active_ver, active_receipt)) = active_identity
        && query.version.is_none_or(|wanted| wanted == active_ver)
    {
        let etag = labels_etag(active_ver, &locale);
        if etag_matches(if_none_match, &etag) {
            return Ok(LabelsOutcome::NotModified { etag });
        }
        if let Some(pack) = host.compiled_pack_for_receipt(&active_receipt) {
            if let Some(template) = pack.cached_labels(&locale) {
                return Ok(LabelsOutcome::Catalog(template.materialize(active_ver)));
            }
            let installed = reader
                .installed_definitions(Some(active_ver))
                .map_err(Refusal::host)?
                .ok_or_else(version_not_found)?;
            let template = resolve_template_from_canonical_set(&installed.canonical_set, &locale)?;
            let catalog = template.materialize(installed.version);
            pack.cache_labels(locale, template);
            return Ok(LabelsOutcome::Catalog(catalog));
        }
    } else if query.version.is_none() {
        return Err(version_not_found());
    }
    let installed = reader
        .installed_definitions(query.version)
        .map_err(Refusal::host)?
        .ok_or_else(version_not_found)?;
    let etag = labels_etag(installed.version, &locale);
    if etag_matches(if_none_match, &etag) {
        return Ok(LabelsOutcome::NotModified { etag });
    }
    let catalog = resolve_from_canonical_set(installed.version, &installed.canonical_set, &locale)?;
    Ok(LabelsOutcome::Catalog(catalog))
}

#[doc = " Resolve the active (or requested) definitions' layered label catalogs for one"]
#[doc = " BCP 47 locale (`GET /v1/labels?locale=<bcp47>`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Missing/mismatched scope or denied `Operation::ReadDefinitions` authority (403),"]
#[doc = " missing/invalid BCP 47 `locale` (400), absent definitions version (404), or host failure (500)."]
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
    match get_labels_conditional(host, query, actor, None)? {
        LabelsOutcome::Catalog(catalog) => Ok(catalog),
        LabelsOutcome::NotModified { .. } => {
            Err(Refusal::host("unexpected 304 without If-None-Match"))
        }
    }
}

#[doc = " Pure resolver over a retained `canonical_set` JSON array, shared by live"]
#[doc = " routes and unit tests."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns a host refusal if `canonical_set` is not a JSON array of envelope"]
#[doc = " objects, or if a `labels` envelope has a missing or malformed payload."]
pub(crate) fn resolve_from_canonical_set(
    definitions_version: u64,
    canonical_set: &str,
    locale: &str,
) -> Result<NornLabelsCatalog, Refusal> {
    let template = resolve_template_from_canonical_set(canonical_set, locale)?;
    Ok(template.materialize(definitions_version))
}

pub(crate) fn resolve_template_from_canonical_set(
    canonical_set: &str,
    locale: &str,
) -> Result<ResolvedLabelsTemplate, Refusal> {
    let locale = canonical_locale(locale);
    let locale = locale.as_str();
    let layers = label_layers(canonical_set)?;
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

    let glossary = glossary_for(glossary_locks, locale, primary);

    let rtl = is_rtl_locale(locale);
    Ok(ResolvedLabelsTemplate {
        locale: locale.to_owned(),
        direction: if rtl {
            "rtl".to_owned()
        } else {
            "ltr".to_owned()
        },
        rtl,
        entries,
        ui_strings,
        glossary,
        required_locales,
    })
}

fn label_layers(
    canonical_set: &str,
) -> Result<Vec<(u8, String, String, LabelCatalogRoot)>, Refusal> {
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
    Ok(layers)
}

fn glossary_for(
    glossary_locks: Vec<norn_ir::labels::GlossaryLock>,
    locale: &str,
    primary: &str,
) -> Vec<NornGlossaryLock> {
    glossary_locks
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
        .collect()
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
