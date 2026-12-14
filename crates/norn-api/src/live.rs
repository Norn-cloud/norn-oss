//! UI-LIVE-1: the frames of the live-read protocol `norn.live.v1`, as typed
//! contract components.
//!
//! A client opens one WebSocket per page and subscribes to GET routes of the
//! cell. The cell answers each subscription the way it answers that GET, as
//! the subscriber, when its inputs change; only a changed answer is
//! sent. The frames carry nothing the GET would not. These types are the wire
//! shape both hosts send (`crates/norn-cell-rivet/src/live.rs` and
//! `apps/norn-cell-do/subscribe.mjs`), published in the `OpenAPI` document so
//! generated clients type them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

use crate::{host::DevHost, refusal::Refusal};
use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;
use utoipa::openapi::schema::{Object, Schema, SchemaType};

/// The WebSocket subprotocol a client asks for.
pub const PROTOCOL: &str = "norn.live.v1";
/// Subscriptions one socket may hold.
pub const MAX_SUBSCRIPTIONS: usize = 8;
/// The largest client frame, in UTF-8 bytes; a larger one closes the socket
/// with 1009.
pub const MAX_MESSAGE: usize = 4096;
/// The longest subscription path, in bytes.
pub const MAX_PATH: usize = 512;

/// Refusal codes a `refused` frame carries.
pub mod codes {
    /// The frame's `id` is not 1 to 64 letters, digits or `_.:-`.
    pub const INVALID_ID: &str = "live.invalid_id";
    /// The path is not one of the cell's GET routes (or is the live route).
    pub const NOT_SUBSCRIBABLE: &str = "live.not_subscribable";
    /// The socket holds [`super::MAX_SUBSCRIPTIONS`] subscriptions already.
    pub const TOO_MANY_SUBSCRIPTIONS: &str = "live.too_many_subscriptions";
    /// The frame is neither `subscribe` nor `unsubscribe`.
    pub const UNKNOWN_MESSAGE: &str = "live.unknown_message";
}

/// A frame the protocol refuses, with its stable code and words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveRefusal {
    /// The frame's `id` is not 1 to 64 letters, digits or `_.:-`.
    InvalidId,
    /// The path is not one of the cell's GET routes.
    NotSubscribable,
    /// The socket holds [`MAX_SUBSCRIPTIONS`] subscriptions already.
    TooManySubscriptions,
    /// The frame is neither `subscribe` nor `unsubscribe`.
    UnknownMessage,
}

impl LiveRefusal {
    /// The stable machine code (`live.*`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidId => codes::INVALID_ID,
            Self::NotSubscribable => codes::NOT_SUBSCRIBABLE,
            Self::TooManySubscriptions => codes::TOO_MANY_SUBSCRIPTIONS,
            Self::UnknownMessage => codes::UNKNOWN_MESSAGE,
        }
    }

    /// The one-line summary a `refused` frame carries.
    #[must_use]
    pub fn message(self) -> String {
        match self {
            Self::InvalidId => "a subscription id is 1 to 64 letters, digits or _.:-".to_owned(),
            Self::NotSubscribable => {
                "a subscription names one of this cell's GET routes".to_owned()
            }
            Self::TooManySubscriptions => {
                format!("at most {MAX_SUBSCRIPTIONS} subscriptions per socket")
            }
            Self::UnknownMessage => "messages are subscribe or unsubscribe".to_owned(),
        }
    }

    /// The `refused` frame for the client frame `id` (none when it named no valid id).
    #[must_use]
    pub fn frame(self, id: Option<&str>) -> LiveServerMessage {
        LiveServerMessage::refused(id, self.code(), self.message())
    }
}

/// A frame a client sends on a live socket (`norn.live.v1`). A frame larger
/// than 4096 UTF-8 bytes closes the socket with 1009; one that is not JSON
/// closes it with 1007.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveClientMessage {
    /// Answer `path` now and after every commit that changes its answer.
    /// Subscribing again under a held `id` replaces that subscription.
    Subscribe {
        /// The client's name for the subscription: 1 to 64 letters, digits
        /// or `_.:-`, unique on its socket.
        id: String,
        /// One of the cell's GET routes with its query (`/v1/…?…`), at most
        /// 512 bytes; never the live route itself.
        path: String,
    },
    /// Stop answering the subscription `id`.
    Unsubscribe {
        /// The subscription's id.
        id: String,
    },
}

/// A frame the cell sends on a live socket (`norn.live.v1`). A token the cell
/// no longer admits closes the socket with 4401; the client reconnects with a
/// fresh one.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveServerMessage {
    /// The route's answer, on subscribe and on every change.
    Snapshot {
        /// The subscription's id.
        id: String,
        /// The HTTP status the GET answers with now (a refusal keeps its own).
        status: u16,
        /// A digest of the status and the answer; a frame is sent only when it
        /// changes.
        digest: String,
        /// The GET's own document, byte for byte (exact decimals stay number
        /// tokens), or null when the answer is not JSON.
        #[schema(schema_with = body_schema, required = true)]
        body: Option<Box<RawValue>>,
    },
    /// The protocol refused a frame: no subscription was made or changed.
    Refused {
        /// The refused subscription's id; null when the frame named no valid
        /// id.
        #[schema(required = true, nullable = true)]
        id: Option<String>,
        /// Stable machine code: `live.invalid_id`, `live.not_subscribable`,
        /// `live.too_many_subscriptions` or `live.unknown_message`.
        code: String,
        /// One-line summary.
        message: String,
    },
}

impl LiveServerMessage {
    /// A refusal of the frame `id` with `code`.
    #[must_use]
    pub fn refused(id: Option<&str>, code: &str, message: impl Into<String>) -> Self {
        Self::Refused {
            id: id.map(str::to_owned),
            code: code.to_owned(),
            message: message.into(),
        }
    }

    /// The answer `body` (the GET's response text) to subscription `id`;
    /// a body that is not JSON is sent as null.
    #[must_use]
    pub fn snapshot(id: &str, status: u16, digest: &str, body: String) -> Self {
        Self::Snapshot {
            id: id.to_owned(),
            status,
            digest: digest.to_owned(),
            body: RawValue::from_string(body).ok(),
        }
    }

    /// The frame's text.
    ///
    /// # Errors
    /// Returns a serialization failure.
    pub fn to_text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

fn body_schema() -> Schema {
    let mut schema = Object::with_type(SchemaType::AnyValue);
    schema.description = Some(
        "The GET's own document, byte for byte (exact decimals stay number tokens), \
         or null when the answer is not JSON."
            .to_owned(),
    );
    Schema::Object(schema)
}

/// Cell data that can change the answer to a live GET.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dependency {
    /// An `ObjectType` collection or one key in it.
    Object {
        /// `ObjectType` as named on the route.
        object_type: String,
        /// The row key, or the whole collection.
        key: Option<String>,
    },
    /// A derived view whose inputs may span object types.
    View,
    /// The caller's inbox and quality-review projection.
    Inbox,
    /// Decision-ledger entries.
    Decisions,
    /// Flow run projections.
    Runs,
    /// Scenario metadata or the result of reading a child world.
    Scenarios,
    /// The route reads definitions and policy only.
    Policy,
}

/// Dependencies of an object route whose row or collection is explicit.
/// Multi-object projections use the view or inbox domain.
#[must_use]
pub fn object_dependency(path: &str) -> Option<Dependency> {
    let path = path.strip_prefix("/v1/objects/")?;
    let (kind, key) = match path.split_once('/') {
        Some((kind, key)) if !kind.is_empty() && !key.is_empty() && !key.contains('/') => {
            (kind, Some(key))
        }
        Some(_) => return None,
        None => (
            [":profile", ":facets", ":quarantined", ":export"]
                .into_iter()
                .find_map(|suffix| path.strip_suffix(suffix))
                .unwrap_or(path),
            None,
        ),
    };
    Some(Dependency::Object {
        object_type: path_segment(kind),
        key: key.map(path_segment),
    })
}

/// Use the URL library's percent decoder, protecting literal delimiters that
/// have special meaning in form data but are ordinary path characters.
fn path_segment(segment: &str) -> String {
    let escaped = segment
        .replace('+', "%2B")
        .replace('&', "%26")
        .replace('=', "%3D");
    url::form_urlencoded::parse(escaped.as_bytes())
        .next()
        .map_or_else(String::new, |(name, _)| name.into_owned())
}

/// Whether the GET names a cursor pinned to the Cell's read frontier.
#[must_use]
pub fn has_cursor(query: &str) -> bool {
    url::form_urlencoded::parse(query.as_bytes()).any(|(name, _)| name == "after")
}

/// Object GETs whose data can be shared once per-principal policy and marking
/// decisions are equivalent. A grid request supplying a bound cursor always
/// uses the individual subject's authorization context.
#[must_use]
pub fn shareable_object(path: &str, query: &str) -> bool {
    let Some(rest) = path.strip_prefix("/v1/objects/") else {
        return false;
    };
    (rest.contains('/') || !rest.contains(':'))
        && !has_cursor(query)
        && matches!(object_dependency(path), Some(Dependency::Object { .. }))
}

/// Plain collection GETs can emit a subject-bound cursor, which keeps the
/// resulting page specific to its original requester.
#[must_use]
pub fn object_page(path: &str) -> bool {
    path.strip_prefix("/v1/objects/")
        .is_some_and(|rest| !rest.contains(['/', ':']))
}

/// Inspect only the page's cursor, leaving response values as received.
#[must_use]
pub fn cursorless_page(body: &str) -> bool {
    #[derive(Deserialize)]
    struct Page {
        next: serde_json::Value,
    }
    serde_json::from_str::<Page>(body).is_ok_and(|page| page.next.is_null())
}

impl<E: SqlEngine> DevHost<E> {
    /// Identify declared types that include each changed concrete record type.
    ///
    /// # Errors
    /// The cell's current model cannot be read.
    pub fn live_object_types(
        &self,
        changed: &BTreeSet<(String, String)>,
    ) -> Result<BTreeSet<(String, String)>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        let model = cell.owner().model();
        let mut expanded = changed.clone();
        let mut types = BTreeMap::new();
        for (concrete, key) in changed {
            let ancestors = types.entry(concrete).or_insert_with(|| {
                model
                    .object_types()
                    .filter(|ty| model.is_a(concrete, ty.name.as_str()))
                    .map(|ty| ty.name.as_str())
                    .collect::<Vec<_>>()
            });
            expanded.extend(
                ancestors
                    .iter()
                    .map(|name| ((*name).to_owned(), key.clone())),
            );
        }
        Ok(expanded)
    }

    /// The active policy revision and whether its reads and reveal decisions
    /// use scope, roles and record attributes without a subject predicate.
    ///
    /// # Errors
    /// The active definitions cannot be read or decoded.
    pub fn live_policy(&self) -> Result<(Option<u64>, bool), Refusal> {
        use norn_ir::access::{AccessCondition, PolicyRoot};

        let Some(active) = self.active_definitions()? else {
            return Ok((None, true));
        };
        let artifacts =
            crate::kernel_set::retained_artifacts(&active.canonical_set).map_err(Refusal::host)?;
        let independent = artifacts
            .iter()
            .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Policy)
            .all(|artifact| {
                let Ok(policy) = serde_json::to_value(artifact.payload.to_json_value())
                    .and_then(serde_json::from_value::<PolicyRoot>)
                else {
                    return false;
                };
                match policy {
                    PolicyRoot::Access(access) => {
                        access.generic_rules.is_empty()
                            && access.rules.iter().all(|rule| {
                                rule.all_of.iter().all(|condition| {
                                    matches!(
                                        condition,
                                        AccessCondition::Role(_) | AccessCondition::Marking(_)
                                    )
                                })
                            })
                    }
                    PolicyRoot::Obligations(_) | PolicyRoot::Approval(_) => true,
                }
            });
        Ok((Some(active.version), independent))
    }

    /// Markings the current verified actor can reveal under the installed
    /// policy. The resolver's request scope must be active.
    ///
    /// # Errors
    /// The marking catalog cannot be read.
    pub fn live_markings(&self, actor: &str) -> Result<Vec<String>, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        Ok(self
            .marking_catalog(&cell.owner().read())?
            .keys()
            .filter(|marking| self.reveals(actor, marking))
            .cloned()
            .collect())
    }
}

/// A finite GET answer authorized by the Cell.
#[derive(Debug, Default)]
pub struct LiveReply {
    /// HTTP status.
    pub status: u16,
    /// Original JSON response body.
    pub body: String,
}

/// The verified disclosure context for a live evaluation.
#[derive(Debug, Ord, PartialOrd, PartialEq, Eq)]
pub struct LiveAuthority {
    /// The Cell scope.
    pub scope: String,
    /// Verified roles.
    pub roles: Vec<String>,
    /// Markings the caller may reveal.
    pub markings: Vec<String>,
    /// The active policy revision.
    pub policy: Option<u64>,
    /// Role declarations that verified the token.
    pub role_table: &'static str,
    /// Kind of the verified caller.
    pub actor_kind: &'static str,
    /// The subject and accountable person for subject-specific responses.
    pub subject: Option<(String, Option<String>)>,
}

type Key = (u64, LiveAuthority, String, String);

/// Answers shared only for the lifetime of one invalidation batch.
#[derive(Default)]
pub struct LiveBatch(Mutex<BTreeMap<Key, Arc<LiveReply>>>);

impl LiveBatch {
    /// Resolve a candidate already authorized by the Cell. A missing
    /// context means the caller is invalid or expired. Pages containing a
    /// subject-bound cursor are never reused across subjects.
    #[must_use]
    pub fn read(
        &self,
        authority: Option<LiveAuthority>,
        epoch: u64,
        (path, query): (&str, &str),
        evaluate: impl FnOnce() -> LiveReply,
    ) -> Option<Arc<LiveReply>> {
        let authority = authority?;
        let subject_shared = authority.subject.is_none();
        let key = (epoch, authority, path.to_owned(), query.to_owned());
        let mut replies = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(reply) = replies.get(&key) {
            return Some(Arc::clone(reply));
        }
        let reply = Arc::new(evaluate());
        if !subject_shared
            || !object_page(path)
            || (reply.status == 200 && cursorless_page(&reply.body))
        {
            replies.insert(key, Arc::clone(&reply));
        }
        Some(reply)
    }
}

/// Read the expiry only for scheduling. The signed token is still resolved
/// independently on the Cell worker before a reply can use the batch cache.
#[must_use]
pub fn expires_at(authorization: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Claims {
        exp: u64,
    }

    let payload = authorization.strip_prefix("Bearer ")?.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    Some(claims.exp.saturating_mul(1000))
}

/// Whether the authorization's claimed expiry has passed. This check is
/// used in addition to the signed-token verifier.
#[must_use]
pub fn expired(authorization: Option<&str>, now: u64) -> bool {
    authorization
        .and_then(expires_at)
        .is_some_and(|at| at <= now)
}

#[cfg(test)]
#[hegel::test(crate::hegel_cases(64))]
fn a_batch_reuses_a_reply_only_for_the_same_authority_epoch_and_cacheable_path(
    tc: hegel::TestCase,
) {
    use hegel::generators as gs;
    type Read = (u8, bool, bool, u64);
    let reads: Vec<Read> = tc.draw(
        gs::vecs(hegel::tuples!(
            crate::ints::<u8>(0, 31),
            gs::booleans(),
            gs::booleans(),
            crate::ints::<u64>(0, 12)
        ))
        .min_size(1)
        .max_size(10),
    );
    let now = tc.draw(crate::ints::<u64>(0, 12_000));
    let batch = LiveBatch::default();
    let mut model: BTreeMap<(u8, bool), String> = BTreeMap::new();
    let mut evaluations = 0_u32;
    for (bits, page, cursor, exp) in reads {
        let token = URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp}}}"#));
        let authorization = format!("Bearer e30.{token}.sig");
        let authority = LiveAuthority {
            scope: if bits & 1 == 0 {
                "org/test"
            } else {
                "org/other"
            }
            .to_owned(),
            roles: (bits & 2 == 0)
                .then(|| "operator".to_owned())
                .into_iter()
                .collect(),
            markings: (bits & 4 == 0)
                .then(|| "financial".to_owned())
                .into_iter()
                .collect(),
            policy: Some(if bits & 8 == 0 { 4 } else { 5 }),
            role_table: "v1",
            actor_kind: "user",
            subject: None,
        };
        let epoch = if bits & 16 == 0 { 4 } else { 5 };
        let path = if page {
            "/v1/objects/plant.Sensor"
        } else {
            "/v1/objects/plant.Sensor/s1"
        };
        let live = exp.saturating_mul(1000) > now;
        let verified = (!expired(Some(&authorization), now)).then_some(authority);
        let mut evaluated = false;
        let reply = batch.read(verified, epoch, (path, ""), || {
            evaluated = true;
            let next = if cursor { "\"c\"" } else { "null" };
            LiveReply {
                status: 200,
                body: format!(r#"{{"next":{next},"n":{evaluations}}}"#),
            }
        });
        if evaluated {
            evaluations = evaluations.saturating_add(1);
        }
        let key = (bits, page);
        let cached = model.get(&key).cloned();
        assert_eq!(reply.is_some(), live);
        assert_eq!(evaluated, live && cached.is_none());
        if let Some(reply) = reply {
            if let Some(cached) = cached {
                assert_eq!(reply.body, cached);
            } else if !page || !cursor {
                model.insert(key, reply.body.clone());
            }
        }
    }
}
