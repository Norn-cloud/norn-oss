#![doc = " PRIVACY-1: marked properties leave the server already projected."]
#![doc = ""]
#![doc = " A property whose effective markings are non-empty never reaches a document"]
#![doc = " as its stored value. Each marking declares its projection in the ontology"]
#![doc = " ([`norn_ir::MaskPolicy`]); the strongest one among a property's markings"]
#![doc = " applies:"]
#![doc = ""]
#![doc = " - `pseudonym`: a stable keyed hash, `<subject> #<10 base32 digits>`. It is"]
#![doc = "   HMAC-SHA256 under a key derived from the host's lineage key and the"]
#![doc = "   cell's scope, over the subject and the value's canonical JSON. Equal"]
#![doc = "   values keep equal pseudonyms within a cell (joins, counts, filters and"]
#![doc = "   sorts still work on them), two cells never share them, and they cannot"]
#![doc = "   be reversed without the key. A host without a key redacts instead."]
#![doc = " - `redacted`: `•••`; `null`: JSON null; `last-n`: `•••` and the final"]
#![doc = "   characters (a value no longer than them is fully redacted)."]
#![doc = " - `refuse`: the property is left out and listed in `withheldProperties`."]
#![doc = ""]
#![doc = " A marking the cell's catalog does not declare, or a row whose marking"]
#![doc = " snapshot is unavailable, fails closed: the property (or every property)"]
#![doc = " is refused. The document says how each property was projected and whether"]
#![doc = " the caller may reveal it; the reveal itself is a governed action with a"]
#![doc = " ledger receipt ([`reveal`](crate::privacy::reveal)). Nothing here trusts the client."]

pub(crate) mod cell_disclosure;
pub mod disclosure;

pub use disclosure::{
    DisclosedDocument, DisclosedObject, DisclosedObjectPage, DisclosedObjectQueryPage,
    DisclosedQueriedObject, serialize_disclosed,
};

use std::collections::BTreeMap;
use std::sync::Arc;

use norn_cell::{HostReader, MAIN_WORLD, ObjectRecord, engine::SqlEngine};
use norn_ir::{MarkingIr, MaskPolicy, RuntimeValue};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{host::DevHost, refusal::Refusal, scope::CellScope};

#[doc = " The text a redacted value is replaced with."]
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

#[doc = " The key a cell's pseudonyms are computed under."]
#[derive(Clone)]
pub struct PseudonymKey([u8; 32]);

impl std::fmt::Debug for PseudonymKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PseudonymKey(..)")
    }
}

#[doc = " The shortest secret a pseudonym key is derived from, in bytes."]
pub const MIN_PSEUDONYM_SECRET_BYTES: usize = 32;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl PseudonymKey {
    #[doc = " The key of the cell at `scope`, derived from the host's secret, or"]
    #[doc = " `None` for a secret shorter than [`MIN_PSEUDONYM_SECRET_BYTES`]."]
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

    #[doc = " The pseudonym of `value` as an identifier of `subject`."]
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
    #[doc = " A keyed, unlinkable stand-in for a derived row's id: its plain id is"]
    #[doc = " a hash of grain values a dictionary could reverse."]
    #[must_use]
    pub fn keyed_id(&self, id: &str) -> String {
        let mut message = b"norn.row-id/1\0".to_vec();
        message.extend_from_slice(id.as_bytes());
        crate::uploads::hex(&crate::uploads::hmac(&self.0, &message))
    }
}

#[doc = " How a derived row's id leaves the server: as it is, or keyed when a"]
#[doc = " grain column carries markings in a cell that declares them. A cell with"]
#[doc = " The cell's declared markings and the kernel's own, by id. Empty exactly"]
#[doc = " when the cell holds no marking label at all, current or past"]
#[doc = " (`DevHost::marking_catalog`): then every field is served as itself."]
pub type MarkingCatalog = Arc<BTreeMap<String, MarkingIr>>;

#[doc = " The labels the kernel writes without any declaration (no declared id"]
#[doc = " holds a `-`): `norn.unknown-lineage` marks a value whose lineage the cell"]
#[doc = " cannot prove, such as a `norn.RuleRun`'s detail, and is withheld (S3,"]
#[doc = " ). They resolve as themselves, never as undeclared."]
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

#[doc = " Whether `catalog` holds a marking the cell's definitions declare, not"]
#[doc = " only the kernel's own."]
pub(crate) fn declares(catalog: &MarkingCatalog) -> bool {
    let built_in = built_in_catalog();
    catalog.keys().any(|id| !built_in.contains_key(id))
}

#[doc = " The catalog of a cell that declares no marking but holds labels: the"]
#[doc = " kernel's own, so every privacy path projects and any other label (one"]
#[doc = " declassified, or whose declaration was removed) withholds its field."]
pub(crate) fn built_in_catalog() -> MarkingCatalog {
    static BUILT_IN: std::sync::LazyLock<MarkingCatalog> =
        std::sync::LazyLock::new(|| Arc::new(built_in_markings().collect()));
    Arc::clone(&BUILT_IN)
}

#[doc = " The marking catalog of the cell's active definitions."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The retained definitions cannot be read."]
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

#[doc = " A row's effective markings by property. `None` when the snapshot is"]
#[doc = " unavailable, which projects every property as refused. A cell that"]
#[doc = " declares no marking has nothing to project."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A store failure."]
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

#[doc = " What a projection did to one row."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projected {
    #[doc = " Every marked property and how it was projected."]
    pub masked: BTreeMap<String, NornMaskedProperty>,
    #[doc = " Properties left out of the row's values."]
    pub withheld: Vec<String>,
}

#[doc = " The strongest projection among `markings`; `None` when one is undeclared."]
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

#[doc = " Apply `mask` to `value` in place; the mode actually applied."]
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

#[doc = " Project `row`'s values for `actor` in place, from its effective"]
#[doc = " `markings` (`None`: unavailable, so every property is refused)."]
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

#[doc = " The longest purpose a reveal keeps, in characters."]
pub const MAX_PURPOSE_CHARS: usize = 500;

fn reveal_denied() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        crate::refusal::codes::AUTHZ_DENIED,
        "the reveal is not authorized",
        "the caller's policy does not allow norn.reveal for every marking on this property",
    )
}

#[utoipa::path(post, path = "/v1/objects/{type}/{id}/reveal", operation_id = "reveal_object_property", params(crate::scope::ScopeQuery, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded.")), request_body = NornRevealRequest, responses((status = 200, description = "The stored value of the marked property and the ledger receipt of this reveal: who, what, when and why.", body = NornRevealed), (status = 400, description = "The request was refused as invalid (`request.invalid`): a malformed body, key or purpose.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, or the caller's policy does not allow `norn.reveal` for every marking on the property.", body = Refusal), (status = 404, description = "The request was refused (`object.not_found`): the object is absent, quarantined or not readable, or the property is not marked; these are not told apart.", body = Refusal), (status = 409, description = "The request was refused: the object changed during the reveal (`object.snapshot_moved`, retryable) or the key was used for another reveal (`reveal.idempotency_conflict`).", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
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
        .cloned()
        .ok_or_else(crate::object_routes::not_found)?;
    if !ids.iter().all(|marking| host.reveals(&actor, marking)) {
        return Err(reveal_denied());
    }
    let receipt = record_reveal(host, &actor, &row, (&request.property, ids), &purpose, key)?;
    Ok(NornRevealed { value, receipt })
}

#[doc = " Commit the receipt of revealing `property` (with its effective"]
#[doc = " `markings`) of `row` to `actor`, after checking the row is still at the"]
#[doc = " version read. The caller has already had the PDP allow every marking."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The row moved (409), the key was used for another reveal (409), or a"]
#[doc = " host failure."]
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
