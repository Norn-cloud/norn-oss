use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::SigningKey;
use http::StatusCode;
use norn_cell::{SqliteCell, engine::SqlEngine};
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Ctx, Definitions, Grant, Policies, Principal, REFUSAL_FORMAT,
    RefusalV2, decide,
};
use norn_ir::v2::claims::ClaimRef;
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::{CellCommit, CellHost, CommitError, RefusalCategory};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::MAX_ACTION_BODY_BYTES;
use crate::host::DevHost;

pub const ROUTE_PREFIX: &str = "/v2/actions/";

pub fn serve<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    (method, path, body): (&str, &str, &str),
    now_ms: u64,
) -> Option<(StatusCode, Value)> {
    path.strip_prefix(ROUTE_PREFIX)?;
    if method != "POST" {
        let refused = refusal(
            "route.method_not_allowed",
            RefusalCategory::Invalid,
            "use POST",
        );
        return Some((StatusCode::METHOD_NOT_ALLOWED, json!(refused)));
    }
    let Some(hosted) = host.hosted_v2() else {
        return Some(refused(&refusal(
            "route.v2_not_mounted",
            RefusalCategory::Visibility,
            "this host serves no browser local cell",
        )));
    };
    let Some(principal) = actor.and_then(|actor| hosted.principal(host, actor)) else {
        return Some(refused(&refusal(
            "authz.unverified",
            RefusalCategory::Permission,
            "no verified principal",
        )));
    };
    let caller = Caller {
        principal,
        consumed: BTreeSet::new(),
        now_ms,
    };
    let Ok(mut cell) = host.cell() else {
        return Some(refused(&internal()));
    };
    Some(hosted.dispatch(&mut *cell, &caller, path, body.as_bytes()))
}

pub struct HostedCell {
    defs: Definitions,
    policies: Policies,
    key: SigningKey,
    ttl_ms: u64,
    issued: AtomicU64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Committed {
    pub output: BTreeMap<String, RuntimeObject>,
    pub receipt_hash: String,
}

pub struct Caller {
    pub principal: Principal,
    pub consumed: BTreeSet<ClaimRef>,
    pub now_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Body {
    #[serde(default)]
    action_id: Option<String>,
    ids: BTreeMap<String, String>,
    #[serde(default)]
    input: RuntimeObject,
    #[serde(default)]
    idempotency_key: Option<String>,
}

impl HostedCell {
    #[must_use]
    pub fn new(defs: Definitions, policies: Policies, key: SigningKey, ttl_ms: u64) -> Self {
        Self {
            defs,
            policies,
            key,
            ttl_ms,
            issued: AtomicU64::new(0),
        }
    }

    fn principal<E: SqlEngine>(&self, host: &DevHost<E>, actor: &str) -> Option<Principal> {
        let verified = host.authorizer.verified_principal(actor)?;
        let clearance: BTreeSet<_> = self
            .defs
            .properties
            .values()
            .flatten()
            .filter(|marking| host.reveals(actor, &marking.0))
            .cloned()
            .collect();
        Some(Principal {
            subject: verified.subject,
            kind: verified.actor_kind,
            roles: verified.roles,
            clearance: clearance.into_iter().collect(),
        })
    }

    pub fn capability(
        &self,
        caller: &Caller,
        msg: &ActionMsg,
    ) -> Result<CapabilityToken, Box<RefusalV2>> {
        let nonce = format!(
            "{}-{}",
            caller.now_ms,
            self.issued.fetch_add(1, Ordering::Relaxed)
        );
        let grant = Grant {
            now_ms: caller.now_ms,
            ttl_ms: self.ttl_ms,
            nonce,
            key: &self.key,
        };
        self.policies
            .issue(&self.defs, &caller.principal, msg, grant)
            .map_err(|error| refusal("action.invalid", RefusalCategory::Invalid, &error.0))
    }

    pub fn commit<E, C, I, S: SqlEngine>(
        &self,
        cell: &mut SqliteCell<E, C, I, S>,
        caller: &Caller,
        msg: &ActionMsg,
    ) -> Result<Committed, Box<RefusalV2>>
    where
        E: Serialize + 'static,
        C: Serialize + DeserializeOwned,
        I: Serialize + DeserializeOwned,
    {
        let decided = self.decide(cell, caller, msg);
        let (Some(commit), Some(preview)) = (decided.commit, decided.preflight.optimistic_preview)
        else {
            return Err(decided.preflight.refusal.map_or_else(internal, Box::new));
        };
        let writes = CellCommit {
            writes: commit.writes,
            ..CellCommit::empty()
        };
        let receipt = cell
            .commit_v2(writes, &commit.admitted, None, None, None)
            .map_err(|error| {
                if let CommitError::Conflict { .. } = error {
                    refusal(
                        "commit.v2.conflict",
                        RefusalCategory::Conflict,
                        &error.to_string(),
                    )
                } else {
                    internal()
                }
            })?;
        let canonical = serde_json::to_value(&receipt)
            .ok()
            .and_then(|value| RuntimeValue::from_json(value).ok())
            .and_then(|value| value.canonical_json().ok())
            .ok_or_else(internal)?;
        Ok(Committed {
            output: preview.output,
            receipt_hash: format!("sha256:{:x}", Sha256::digest(canonical)),
        })
    }

    pub fn preflight<E, C, I, S: SqlEngine>(
        &self,
        cell: &SqliteCell<E, C, I, S>,
        caller: &Caller,
        msg: &ActionMsg,
    ) -> Option<RefusalV2>
    where
        E: Serialize + 'static,
        C: Serialize + DeserializeOwned,
        I: Serialize + DeserializeOwned,
    {
        self.decide(cell, caller, msg).preflight.refusal
    }

    fn decide<E, C, I, S: SqlEngine>(
        &self,
        cell: &SqliteCell<E, C, I, S>,
        caller: &Caller,
        msg: &ActionMsg,
    ) -> norn_cell_wasm::Decided
    where
        E: Serialize + 'static,
        C: Serialize + DeserializeOwned,
        I: Serialize + DeserializeOwned,
    {
        let ctx = Ctx {
            defs: &self.defs,
            host: cell,
            principal: &caller.principal,
            consumed: &caller.consumed,
            now_ms: caller.now_ms,
            authz: &self.policies,
        };
        decide(&ctx, msg)
    }

    pub fn dispatch<E, C, I, S: SqlEngine>(
        &self,
        cell: &mut SqliteCell<E, C, I, S>,
        caller: &Caller,
        path: &str,
        body: &[u8],
    ) -> (StatusCode, Value)
    where
        E: Serialize + 'static,
        C: Serialize + DeserializeOwned,
        I: Serialize + DeserializeOwned,
    {
        let Some((action_id, verb)) = path
            .strip_prefix(ROUTE_PREFIX)
            .map(|rest| rest.split_once('/').unwrap_or((rest, "")))
            .filter(|(_, verb)| matches!(*verb, "capability" | "preflight" | ""))
        else {
            return refused(&refusal(
                "route.not_found",
                RefusalCategory::Visibility,
                "no such route",
            ));
        };
        let msg = match message(action_id, verb, body) {
            Ok(msg) => msg,
            Err(error) => return refused(&error),
        };
        match verb {
            "capability" => match self.capability(caller, &msg) {
                Ok(token) => (StatusCode::OK, json!(token)),
                Err(error) => refused(&error),
            },
            "preflight" => match self.preflight(cell, caller, &msg) {
                None => (StatusCode::OK, json!({"ok": true})),
                Some(error) => (status(&error), json!({"ok": false, "refusal": error})),
            },
            "" => match self.commit(cell, caller, &msg) {
                Ok(done) => (
                    StatusCode::OK,
                    json!({"ok": true, "output": done.output, "receiptHash": done.receipt_hash}),
                ),
                Err(error) => (status(&error), json!({"ok": false, "refusal": error})),
            },
            _ => refused(&refusal(
                "route.not_found",
                RefusalCategory::Visibility,
                "no such route",
            )),
        }
    }
}

fn message(action_id: &str, verb: &str, body: &[u8]) -> Result<ActionMsg, Box<RefusalV2>> {
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(refusal(
            "action.body_too_large",
            RefusalCategory::Limit,
            "the request body is too large",
        ));
    }
    let body: Body = serde_json::from_slice(body).map_err(|error| {
        refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            &error.to_string(),
        )
    })?;
    if body
        .action_id
        .as_deref()
        .is_some_and(|named| named != action_id)
    {
        return Err(refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            "actionId differs from the route",
        ));
    }
    let idempotency_key = match (body.idempotency_key, verb) {
        (Some(key), "") => key,
        (None, "") => {
            return Err(refusal(
                "action.idempotency_key",
                RefusalCategory::Invalid,
                "idempotencyKey is required",
            ));
        }
        (key, _) => key.unwrap_or_default(),
    };
    Ok(ActionMsg {
        action_id: action_id.to_owned(),
        ids: body.ids,
        input: body.input,
        idempotency_key,
    })
}

fn status(refusal: &RefusalV2) -> StatusCode {
    match refusal.category {
        RefusalCategory::Visibility => StatusCode::NOT_FOUND,
        RefusalCategory::Permission => StatusCode::FORBIDDEN,
        RefusalCategory::Conflict | RefusalCategory::Precondition => StatusCode::CONFLICT,
        RefusalCategory::Invalid => StatusCode::BAD_REQUEST,
        RefusalCategory::Limit => StatusCode::PAYLOAD_TOO_LARGE,
        RefusalCategory::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn refused(refusal: &RefusalV2) -> (StatusCode, Value) {
    (status(refusal), json!(refusal))
}

fn refusal(code: &str, category: RefusalCategory, message: &str) -> Box<RefusalV2> {
    Box::new(RefusalV2 {
        format: REFUSAL_FORMAT.to_owned(),
        retryable: category == RefusalCategory::Conflict,
        reason: None,
        code: code.to_owned(),
        category,
        message: message.to_owned(),
        explanation: message.to_owned(),
    })
}

fn internal() -> Box<RefusalV2> {
    refusal(
        "internal",
        RefusalCategory::Internal,
        "the cell could not decide this request",
    )
}
