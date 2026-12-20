pub(crate) mod cell_disclosure;
pub mod disclosure;

pub use disclosure::{
    DisclosedDocument, DisclosedObject, DisclosedObjectPage, DisclosedObjectQueryPage,
    DisclosedQueriedObject, serialize_disclosed,
};

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::Arc;

use norn_cell::{HostReader, MAIN_WORLD, ObjectRecord, engine::SqlEngine};
use norn_ir::{MarkingIr, MaskPolicy, RuntimeValue};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{host::DevHost, refusal::Refusal, scope::CellScope};

pub const REDACTED_TEXT: &str = "•••";

#[doc = " How a marked property was projected for this caller."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum NornMaskMode {
    #[doc = " A stable pseudonym replaced the value."]
    Pseudonym,
    #[doc = " `•••` replaced the value."]
    Redacted,
    #[doc = " JSON null replaced the value."]
    Null,
    #[doc = " Only the final characters are shown."]
    LastN,
    #[doc = " The property was left out of `values`."]
    Refuse,
}

#[doc = " One marked property of a document: how it was projected and whether the"]
#[doc = " caller may reveal it (`POST /v1/objects/{type}/{id}:reveal`)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornMaskedProperty {
    #[doc = " The projection applied."]
    pub mode: NornMaskMode,
    #[doc = " The property's effective markings."]
    pub markings: Vec<String>,
    #[doc = " The caller's policy allows `norn.reveal` for every one of them. The"]
    #[doc = " document still never carries the value."]
    pub revealable: bool,
}

#[derive(Clone)]
pub struct PseudonymKey([u8; 32]);

impl std::fmt::Debug for PseudonymKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PseudonymKey(..)")
    }
}

pub const MIN_PSEUDONYM_SECRET_BYTES: usize = 32;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl PseudonymKey {
    #[must_use]
    pub fn derive(secret: &[u8], scope: &CellScope) -> Option<Self> {
        if secret.len() < MIN_PSEUDONYM_SECRET_BYTES {
            return None;
        }
        let mut info = b"norn.pseudonym.cell/1\0".to_vec();
        info.extend_from_slice(scope.org_id.as_bytes());
        info.push(0);
        info.extend_from_slice(scope.environment_id.as_bytes());
        let mut key = [0_u8; 32];
        key.copy_from_slice(&crate::uploads::hmac(secret, &info));
        Some(Self(key))
    }

    #[must_use]
    pub fn pseudonym(&self, subject: &str, value: &RuntimeValue) -> String {
        let canonical = value
            .canonical_json()
            .unwrap_or_else(|_| format!("{value:?}").into_bytes());
        let mut message = b"norn.pseudonym/1\0".to_vec();
        message.extend_from_slice(subject.as_bytes());
        message.push(0);
        message.extend_from_slice(&canonical);
        let digest = crate::uploads::hmac(&self.0, &message);
        let mut bits = digest
            .iter()
            .take(8)
            .fold(0_u64, |acc, byte| (acc << 8) | u64::from(*byte))
            >> 14;
        let mut digits = [0_u8; 10];
        for digit in digits.iter_mut().rev() {
            *digit = CROCKFORD
                .get(usize::try_from(bits & 31).unwrap_or_default())
                .copied()
                .unwrap_or(b'0');
            bits >>= 5;
        }
        format!("{subject} #{}", String::from_utf8_lossy(&digits))
    }
}

impl PseudonymKey {
    #[must_use]
    pub fn keyed_id(&self, id: &str) -> String {
        let mut message = b"norn.row-id/1\0".to_vec();
        message.extend_from_slice(id.as_bytes());
        crate::uploads::hex(&crate::uploads::hmac(&self.0, &message))
    }
}

pub type MarkingCatalog = Arc<BTreeMap<String, MarkingIr>>;

fn built_in_markings() -> impl Iterator<Item = (String, MarkingIr)> {
    [MarkingIr {
        id: norn_ir::MarkingId("norn.unknown-lineage".to_owned()),
        label: "Unknown lineage".to_owned(),
        severity: norn_ir::MarkingSeverity::High,
        category: "norn.lineage".to_owned(),
        mask: MaskPolicy::Refuse {},
    }]
    .into_iter()
    .map(|marking| (marking.id.0.clone(), marking))
}

pub(crate) fn declares(catalog: &MarkingCatalog) -> bool {
    let built_in = built_in_catalog();
    catalog.keys().any(|id| !built_in.contains_key(id))
}

pub(crate) fn built_in_catalog() -> MarkingCatalog {
    static BUILT_IN: std::sync::LazyLock<MarkingCatalog> =
        std::sync::LazyLock::new(|| Arc::new(built_in_markings().collect()));
    Arc::clone(&BUILT_IN)
}

pub(crate) fn catalog_of<E: SqlEngine>(
    reader: &HostReader<'_, E>,
) -> Result<(Option<u64>, MarkingCatalog), Refusal> {
    let version = reader.active_definitions_version().map_err(Refusal::host)?;
    let Some(set) = reader
        .installed_definitions(version)
        .map_err(Refusal::host)?
    else {
        return Ok((version, Arc::default()));
    };
    let artifacts =
        crate::kernel_set::retained_artifacts(&set.canonical_set).map_err(Refusal::host)?;
    let mut catalog: BTreeMap<String, MarkingIr> =
        norn_checker::marking_catalog_from_artifacts(&artifacts)
            .into_iter()
            .map(|(id, marking)| (id.0, marking))
            .collect();
    if !catalog.is_empty() {
        catalog.extend(built_in_markings());
    }
    Ok((version, Arc::new(catalog)))
}

pub(crate) fn row_markings<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    catalog: &MarkingCatalog,
    row: &ObjectRecord,
) -> Result<Option<BTreeMap<String, Vec<String>>>, Refusal> {
    if catalog.is_empty() {
        return Ok(Some(BTreeMap::new()));
    }
    reader
        .effective_markings(MAIN_WORLD, &row.object_type, &row.id, None)
        .map_err(Refusal::host)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projected {
    pub masked: BTreeMap<String, NornMaskedProperty>,
    pub withheld: Vec<String>,
}

pub(crate) fn strongest(catalog: &MarkingCatalog, markings: &[String]) -> Option<MaskPolicy> {
    let mut chosen: Option<MaskPolicy> = None;
    for id in markings {
        let mask = &catalog.get(id)?.mask;
        let stronger = match (&chosen, mask) {
            (None, _) => true,
            (Some(MaskPolicy::LastN { count: old }), MaskPolicy::LastN { count }) => count < old,
            (Some(current), candidate) => candidate.strength() > current.strength(),
        };
        if stronger {
            chosen = Some(mask.clone());
        }
    }
    chosen
}

fn text_of(value: &RuntimeValue) -> String {
    value.as_str().map_or_else(
        || {
            value
                .canonical_json()
                .map_or_default(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        },
        str::to_owned,
    )
}

pub(crate) fn apply(
    mask: &MaskPolicy,
    key: Option<&PseudonymKey>,
    value: &mut RuntimeValue,
) -> NornMaskMode {
    if matches!(value, RuntimeValue::Null) {
        return match mask {
            MaskPolicy::Pseudonym { .. } => NornMaskMode::Pseudonym,
            MaskPolicy::Redacted {} => NornMaskMode::Redacted,
            MaskPolicy::Null {} => NornMaskMode::Null,
            MaskPolicy::LastN { .. } => NornMaskMode::LastN,
            MaskPolicy::Refuse {} => NornMaskMode::Refuse,
        };
    }
    match mask {
        MaskPolicy::Pseudonym { subject } => {
            if let Some(key) = key {
                *value = RuntimeValue::String(key.pseudonym(subject, value));
                NornMaskMode::Pseudonym
            } else {
                *value = RuntimeValue::String(REDACTED_TEXT.to_owned());
                NornMaskMode::Redacted
            }
        }
        MaskPolicy::Redacted {} => {
            *value = RuntimeValue::String(REDACTED_TEXT.to_owned());
            NornMaskMode::Redacted
        }
        MaskPolicy::Null {} => {
            *value = RuntimeValue::Null;
            NornMaskMode::Null
        }
        MaskPolicy::LastN { count } => {
            let text = text_of(value);
            let chars: Vec<char> = text.chars().collect();
            let keep = usize::try_from(*count).unwrap_or(usize::MAX);
            let tail: String = if chars.len() > keep {
                chars
                    .get(chars.len().saturating_sub(keep)..)
                    .unwrap_or_default()
                    .iter()
                    .collect()
            } else {
                String::new()
            };
            *value = RuntimeValue::String(format!("{REDACTED_TEXT}{tail}"));
            NornMaskMode::LastN
        }
        MaskPolicy::Refuse {} => NornMaskMode::Refuse,
    }
}

fn project<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    markings: Option<&BTreeMap<String, Vec<String>>>,
    row: &mut ObjectRecord,
) -> Projected {
    let mut projected = Projected::default();
    let Some(markings) = markings else {
        for property in std::mem::take(&mut row.values).into_keys() {
            projected.masked.insert(
                property.clone(),
                NornMaskedProperty {
                    mode: NornMaskMode::Refuse,
                    markings: Vec::new(),
                    revealable: false,
                },
            );
            projected.withheld.push(property);
        }
        return projected;
    };
    for (property, ids) in markings.iter().filter(|(_, ids)| !ids.is_empty()) {
        let Some(value) = row.values.get_mut(property) else {
            continue;
        };
        let mask = strongest(catalog, ids);
        let revealable = mask.is_some() && ids.iter().all(|id| host.reveals(actor, id));
        let mask = mask.unwrap_or(MaskPolicy::Refuse {});
        let mode = apply(&mask, host.pseudonym_key(), value);
        if mode == NornMaskMode::Refuse {
            row.values.remove(property);
            projected.withheld.push(property.clone());
        }
        projected.masked.insert(
            property.clone(),
            NornMaskedProperty {
                mode,
                markings: ids.clone(),
                revealable,
            },
        );
    }
    projected
}

#[doc = " `POST /v1/objects/{type}/{id}:reveal` request body."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornRevealRequest {
    #[doc = " The marked property to reveal."]
    pub property: String,
    #[doc = " Why the caller needs the value; kept in the receipt."]
    #[serde(default)]
    pub purpose: Option<String>,
    #[doc = " The caller's key for this reveal: a retry with the same key replays"]
    #[doc = " the first receipt."]
    pub idempotency_key: String,
    #[serde(default, deserialize_with = "present_version")]
    #[schema(value_type = Option<u64>, minimum = 1, nullable = false)]
    pub expected_version: Option<NonZeroU64>,
}

fn present_version<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<NonZeroU64>, D::Error> {
    NonZeroU64::deserialize(deserializer).map(Some)
}

impl NornRevealRequest {
    pub(crate) fn parse(
        body: &str,
        headers: &BTreeMap<String, Vec<String>>,
    ) -> Result<Self, Refusal> {
        let mut request: Self =
            serde_json::from_str(body).map_err(|error| Refusal::invalid(error.to_string()))?;
        let mut fields = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("if-match"));
        let Some((_, values)) = fields.next() else {
            return Ok(request);
        };
        let invalid =
            || Refusal::invalid("If-Match requires a single strong quoted positive object version");
        let [value] = values.as_slice() else {
            return Err(invalid());
        };
        if fields.next().is_some() {
            return Err(invalid());
        }
        let version = value
            .trim_matches([' ', '\t'])
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .filter(|v| !v.starts_with('0') && v.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|v| v.parse::<NonZeroU64>().ok())
            .ok_or_else(invalid)?;
        if request
            .expected_version
            .is_some_and(|expected| expected != version)
        {
            return Err(Refusal::invalid("expectedVersion and If-Match must agree"));
        }
        request.expected_version = Some(version);
        Ok(request)
    }
}

#[doc = " The receipt a reveal wrote to the ledger."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornRevealReceipt {
    #[doc = " The ledger position of the receipt."]
    pub commit_seq: u64,
    #[doc = " The receipt's hash."]
    pub receipt_hash: String,
    #[doc = " When the value was revealed (the commit's logical time, ms)."]
    pub revealed_at: u64,
    #[doc = " Who it was revealed to."]
    pub actor: String,
    #[doc = " The object type."]
    pub object_type: String,
    #[doc = " The object id."]
    pub id: String,
    #[doc = " The property revealed."]
    pub property: String,
    #[doc = " The fact version revealed."]
    pub version: u64,
    #[doc = " The markings the reveal was decided for."]
    pub markings: Vec<String>,
    #[doc = " The purpose given; empty when none."]
    pub purpose: String,
    #[doc = " The receipt replayed an earlier reveal under the same key."]
    pub replayed: bool,
}

#[doc = " A revealed value and its receipt."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornRevealed {
    #[doc = " The stored value; decimals are exact JSON number tokens."]
    #[schema(schema_with = revealed_value_schema)]
    pub value: RuntimeValue,
    #[doc = " The ledger receipt of this reveal."]
    pub receipt: NornRevealReceipt,
}

fn revealed_value_schema() -> utoipa::openapi::schema::Schema {
    let mut schema =
        utoipa::openapi::schema::Object::with_type(utoipa::openapi::schema::SchemaType::AnyValue);
    schema.description = Some(
        "The stored value, of the property's type; decimals are exact JSON number tokens."
            .to_owned(),
    );
    utoipa::openapi::schema::Schema::Object(schema)
}

pub const MAX_PURPOSE_CHARS: usize = 500;

fn reveal_denied() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        crate::refusal::codes::AUTHZ_DENIED,
        "the reveal is not authorized",
        "the caller's policy does not allow norn.reveal for every marking on this property",
    )
}

#[utoipa::path(post, path = "/v1/objects/{type}/{id}/reveal", operation_id = "reveal_object_property", params(crate::scope::ScopeQuery, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded."), ("If-Match" = Option<String>, Header, description = "Single strong quoted decimal object version. Must agree with expectedVersion when supplied.")), request_body = NornRevealRequest, responses((status = 200, description = "The stored value of the marked property and the ledger receipt of this reveal: who, what, when and why.", body = NornRevealed), (status = 400, description = "The request was refused as invalid (`request.invalid`): a malformed body, key, purpose or version constraint.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, or the caller's policy does not allow `norn.reveal` for every marking on the property.", body = Refusal), (status = 404, description = "The request was refused (`object.not_found`): the object is absent, quarantined or not readable, or the property is not marked; these are not told apart.", body = Refusal), (status = 409, description = "The request was refused: the object changed during the reveal (`object.snapshot_moved`, retryable) or the key was used for another reveal (`reveal.idempotency_conflict`).", body = Refusal), (status = 412, description = "The selected object version is stale (`object.version_mismatch`). No value or reveal receipt was issued.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
#[doc = " PRIVACY-2: reveal one marked property of one readable object to `actor`."]
#[doc = " The row gate (Population and Values) applies first, so an unreadable"]
#[doc = " object refuses like an absent one. The PDP then decides `norn.reveal` for"]
#[doc = " every effective marking of the property; the receipt is committed before"]
#[doc = " the value is returned, so no value leaves without one."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A denied gate (403), an absent, invisible or quarantined object (404), a"]
#[doc = " property that is not marked or not present (404 `object.not_found`), a"]
#[doc = " denied reveal (403), an invalid body (400), or a host failure."]
pub fn reveal<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &crate::scope::ScopeQuery,
    actor: Option<&str>,
    (object_type, id): (&str, &str),
    request: &NornRevealRequest,
    access: &dyn crate::object_routes::ObjectAccess,
) -> Result<NornRevealed, Refusal> {
    let key = request.idempotency_key.as_str();
    if key.is_empty() || key.len() > 128 {
        return Err(Refusal::invalid("idempotencyKey must be 1..=128 bytes"));
    }
    let purpose = request.purpose.clone().unwrap_or_default();
    if purpose.chars().count() > MAX_PURPOSE_CHARS || purpose.chars().any(char::is_control) {
        return Err(Refusal::invalid(format!(
            "purpose must be at most {MAX_PURPOSE_CHARS} characters without control characters"
        )));
    }
    let (_epoch, actor) =
        crate::object_routes::collection(host, scope, actor, object_type, access)?;
    let (row, markings, sources) = {
        let cell = host.cell()?;
        let reader = cell.owner().read();
        if !reader.model().has_type(object_type) {
            return Err(crate::object_routes::not_found());
        }
        let row = reader
            .object(MAIN_WORLD, object_type, id)
            .map_err(Refusal::host)?
            .ok_or_else(crate::object_routes::not_found)?;
        if reader
            .observation_is_quarantined(MAIN_WORLD, &row)
            .map_err(Refusal::host)?
        {
            return Err(crate::object_routes::not_found());
        }
        let markings = reader
            .effective_markings(MAIN_WORLD, &row.object_type, &row.id, None)
            .map_err(Refusal::host)?
            .ok_or_else(crate::object_routes::not_found)?;
        let sources = reader
            .run_question_source_types(MAIN_WORLD, &row.object_type, &row.id)
            .map_err(Refusal::host)?;
        (row, markings, sources)
    };
    if !crate::object_routes::row_and_sources_readable(host, access, &actor, &row, &sources) {
        return Err(crate::object_routes::not_found());
    }
    let ids = markings
        .get(&request.property)
        .filter(|ids| !ids.is_empty())
        .cloned()
        .ok_or_else(crate::object_routes::not_found)?;
    let value = row
        .values
        .get(&request.property)
        .ok_or_else(crate::object_routes::not_found)?;
    if !ids.iter().all(|marking| host.reveals(&actor, marking)) {
        return Err(reveal_denied());
    }
    if request
        .expected_version
        .is_some_and(|selected| selected.get() != row.version)
    {
        return Err(Refusal::new(
            http::StatusCode::PRECONDITION_FAILED,
            crate::refusal::codes::OBJECT_VERSION_MISMATCH,
            "the selected object version is stale",
            "read the latest version and select the property again",
        ));
    }
    let receipt = record_reveal(host, &actor, &row, (&request.property, ids), &purpose, key)?;
    Ok(NornRevealed {
        value: value.clone(),
        receipt,
    })
}

pub(crate) fn record_reveal<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    row: &ObjectRecord,
    (property, markings): (&str, Vec<String>),
    purpose: &str,
    key: &str,
) -> Result<NornRevealReceipt, Refusal> {
    let receipt = norn_cell::MarkingReveal {
        object_type: row.object_type.clone(),
        key: row.id.clone(),
        property: property.to_owned(),
        version: row.version,
        markings,
        actor: actor.to_owned(),
        purpose: purpose.to_owned(),
    };
    let outcome = {
        let mut cell = host.cell()?;
        let current = cell
            .owner()
            .read()
            .version(MAIN_WORLD, &row.object_type, &row.id)
            .map_err(Refusal::host)?;
        if current != row.version {
            return Err(crate::object_routes::snapshot_moved());
        }
        cell.record_reveal(&format!("reveal:{actor}:{key}"), &receipt)
            .map_err(|error| {
                if matches!(error, norn_cell::CellError::IdempotencyConflict(_)) {
                    Refusal::new(
                        http::StatusCode::CONFLICT,
                        "reveal.idempotency_conflict",
                        "the idempotency key was used for another reveal",
                        "use a new key for a new reveal",
                    )
                } else {
                    Refusal::host(error)
                }
            })?
    };
    let replayed = matches!(outcome, norn_cell::CommitOutcome::Replayed(_));
    let committed = outcome.receipt();
    Ok(NornRevealReceipt {
        commit_seq: committed.body.commit_seq,
        receipt_hash: committed.hash.clone(),
        revealed_at: committed.body.logical_time,
        actor: receipt.actor,
        object_type: receipt.object_type,
        id: receipt.key,
        property: receipt.property,
        version: receipt.version,
        markings: receipt.markings,
        purpose: receipt.purpose,
        replayed,
    })
}
