#![forbid(unsafe_code)]

mod authz;
pub mod commitment_sync;
mod commitment_sync_core;
#[cfg(any(feature = "conformance", not(target_arch = "wasm32")))]
mod conformance;
mod decide;
mod defs;
#[cfg(not(target_arch = "wasm32"))]
mod issuer;
mod query;
mod snapshot;
mod values;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use norn_ir::v2::claims::ClaimRef;

pub use authz::{
    Authorize, AuthzKeys, CAPABILITY_FORMAT, Capability, CapabilityToken, Decision, NonceRegistry,
    ObjectRef, REFRESH, TokenGate, authority, hex,
};
#[cfg(any(feature = "conformance", not(target_arch = "wasm32")))]
pub use conformance::conformance_json;
pub use decide::{
    ActionMsg, Change, Commit, Ctx, Decided, MaskedField, Preflight, Preview, Principal,
    REFUSAL_FORMAT, RefusalV2, RevealPrompt, decide, decide_with_catalog,
};
pub use defs::{Definitions, DefsError, FUEL_BUDGET};
#[cfg(not(target_arch = "wasm32"))]
pub use issuer::{Grant, IssueError, Policies};
pub use query::{Answer, Overlay, Patch, Query, QueryRow};
use serde::{Deserialize, Serialize};
pub use snapshot::{Delta, DeltaRefused, ReadOnly, Row, Snapshot, SnapshotHost};

macro_rules! string_error {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $name(pub String);

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl std::error::Error for $name {}
    };
}
pub(crate) use string_error;

string_error!(CellError);

fn input_error(what: &str, error: impl fmt::Display) -> CellError {
    CellError(format!("{what}: {error}"))
}

pub struct LocalCell {
    defs: Rc<Definitions>,
    principal: Principal,
    consumed: BTreeSet<ClaimRef>,
    nonces: RefCell<NonceRegistry>,
    now_ms: u64,
    scope_key: String,
    version: u64,
    unpredictable: bool,
    host: SnapshotHost,
    commitments: commitment_sync::EdgeCommitmentController,
}

fn parse_json<T: serde::de::DeserializeOwned>(what: &str, text: &str) -> Result<T, CellError> {
    serde_json::from_str(text).map_err(|e| input_error(what, e))
}

fn encode_json<T: Serialize>(what: &str, value: &T) -> Result<String, CellError> {
    serde_json::to_string(value).map_err(|e| input_error(what, e))
}

impl LocalCell {
    pub fn load(definitions: &str, snapshot: &str) -> Result<Self, CellError> {
        let defs =
            Definitions::from_json(definitions).map_err(|e| input_error("definitions", e))?;
        let snapshot: Snapshot = parse_json("snapshot", snapshot)?;
        Ok(Self {
            defs: Rc::new(defs),
            principal: snapshot.principal,
            consumed: snapshot.consumed,
            nonces: RefCell::new(NonceRegistry::new()),
            now_ms: snapshot.now_ms,
            scope_key: snapshot.scope_key,
            version: snapshot.version,
            unpredictable: snapshot.unpredictable,
            host: SnapshotHost::from_rows(snapshot.rows),
            commitments: commitment_sync::EdgeCommitmentController::new(),
        })
    }

    pub fn apply_delta(&mut self, delta: Delta) -> Result<(), DeltaRefused> {
        snapshot::validate_delta(&self.scope_key, self.version, &delta)?;
        self.version = delta.version;
        for row in delta.rows {
            self.host.upsert(row);
        }
        self.consumed.extend(delta.consumed);
        if let Some(ts) = delta.now_ms {
            self.now_ms = self.now_ms.max(ts);
        }
        Ok(())
    }

    pub fn apply(&mut self, delta: &str) -> Result<(), CellError> {
        let delta: Delta = parse_json("delta", delta)?;
        self.apply_delta(delta)
            .map_err(|refused| CellError(refused.to_string()))
    }

    #[must_use]
    pub fn query(&self, query: &Query) -> Answer {
        self.query_with_token(query, None, self.now_ms)
    }

    #[must_use]
    pub fn query_with_token(
        &self,
        query: &Query,
        token: Option<&CapabilityToken>,
        now_ms: u64,
    ) -> Answer {
        let now_ms = now_ms.max(self.now_ms);
        let nonces = self.nonces.borrow();
        let clearance = token.map_or_default(|tok| {
            authz::verified_query_clearance(&self.defs, &self.principal, tok, now_ms, &nonces)
        });
        query::answer(
            &self.defs,
            &self.host,
            &clearance,
            &self.scope_key,
            self.version,
            query,
        )
    }

    pub fn query_json(&self, query: &str) -> Result<String, CellError> {
        let query: Query = parse_json("query", query)?;
        encode_json("answer", &self.query(&query))
    }

    pub fn query_with_token_json(
        &self,
        query: &str,
        token: Option<&str>,
        now_ms: u64,
    ) -> Result<String, CellError> {
        let query: Query = parse_json("query", query)?;
        let token: Option<CapabilityToken> = token
            .map(|text| parse_json("capability token", text))
            .transpose()?;
        encode_json(
            "answer",
            &self.query_with_token(&query, token.as_ref(), now_ms),
        )
    }

    #[must_use]
    pub fn fork(&self, overlay: Overlay) -> Self {
        self.fork_with_token(overlay, None, self.now_ms)
    }

    #[must_use]
    pub fn fork_with_token(
        &self,
        overlay: Overlay,
        token: Option<&CapabilityToken>,
        now_ms: u64,
    ) -> Self {
        let now_ms = now_ms.max(self.now_ms);
        let nonces = self.nonces.borrow().clone();
        let clearance = token.map_or_default(|tok| {
            authz::verified_query_clearance(&self.defs, &self.principal, tok, now_ms, &nonces)
        });
        let mut host = self.host.clone();
        query::apply_overlay(&self.defs, &clearance, &mut host, overlay.rows);
        let mut consumed = self.consumed.clone();
        consumed.extend(overlay.consumed);
        Self {
            defs: Rc::clone(&self.defs),
            principal: self.principal.clone(),
            consumed,
            nonces: RefCell::new(nonces),
            now_ms: overlay.now_ms.unwrap_or(self.now_ms),
            scope_key: self.scope_key.clone(),
            version: self.version,
            unpredictable: self.unpredictable,
            host,
            commitments: commitment_sync::EdgeCommitmentController::new(),
        }
    }

    pub fn fork_json(&self, overlay: Option<&str>) -> Result<Self, CellError> {
        let overlay: Overlay = overlay
            .map(|text| parse_json("overlay", text))
            .transpose()?
            .unwrap_or_default();
        Ok(self.fork(overlay))
    }

    pub fn consume_nonce(&mut self, nonce: &str) {
        self.nonces.borrow_mut().consume(nonce.to_owned());
    }

    #[must_use]
    pub fn decide(
        &mut self,
        msg: &ActionMsg,
        token: Option<&CapabilityToken>,
        now_ms: u64,
    ) -> Decided {
        if self.unpredictable {
            return decide::unpredictable(&msg.action_id);
        }
        let now_ms = now_ms.max(self.now_ms);
        let decided = {
            let nonces = self.nonces.borrow();
            let gate = TokenGate::with_nonces(token, now_ms, &nonces);
            let ctx = Ctx {
                defs: &self.defs,
                host: &self.host,
                principal: &self.principal,
                consumed: &self.consumed,
                now_ms,
                authz: &gate,
            };
            decide(&ctx, msg)
        };
        if decided.commit.is_some()
            && let Some(tok) = token
        {
            self.nonces.borrow_mut().consume(tok.claims.nonce.clone());
        }
        decided
    }

    #[must_use]
    pub fn preflight(
        &self,
        msg: &ActionMsg,
        token: Option<&CapabilityToken>,
        now_ms: u64,
    ) -> Preflight {
        if self.unpredictable {
            return decide::unpredictable(&msg.action_id).preflight;
        }
        let now_ms = now_ms.max(self.now_ms);
        let preflight = {
            let nonces = self.nonces.borrow();
            let gate = TokenGate::with_nonces(token, now_ms, &nonces);
            let ctx = Ctx {
                defs: &self.defs,
                host: &self.host,
                principal: &self.principal,
                consumed: &self.consumed,
                now_ms,
                authz: &gate,
            };
            decide(&ctx, msg).preflight
        };
        if let Some(tok) = token {
            let authorized = {
                let nonces = self.nonces.borrow();
                preflight
                    .refusal
                    .as_ref()
                    .is_none_or(|refusal| !refusal.code.starts_with("authz."))
                    && authz::token_is_authorized_for_binding(
                        &self.defs,
                        &self.principal,
                        tok,
                        now_ms,
                        &nonces,
                    )
            };
            if authorized {
                self.nonces.borrow_mut().bind(
                    tok.claims.nonce.clone(),
                    msg.action_id.clone(),
                    msg.idempotency_key.clone(),
                );
            }
        }
        preflight
    }

    pub fn preflight_json(
        &self,
        action_msg: &str,
        token: Option<&str>,
        now_ms: u64,
    ) -> Result<String, CellError> {
        let msg: ActionMsg = parse_json("action message", action_msg)?;
        let token: Option<CapabilityToken> = token
            .map(|text| parse_json("capability token", text))
            .transpose()?;
        encode_json("preflight", &self.preflight(&msg, token.as_ref(), now_ms))
    }

    pub fn pin_commitment(
        &mut self,
        commitment: &commitment_sync::EdgeCommitmentWire,
    ) -> Result<commitment_sync::EdgeCommitmentWire, commitment_sync::EdgeSyncError> {
        if self.scope_key.is_empty() || commitment.scope_key != self.scope_key {
            return Err(commitment_sync::EdgeSyncError::ScopeMismatch);
        }
        if self.principal.subject.is_empty() || commitment.recipient != self.principal.subject {
            return Err(commitment_sync::EdgeSyncError::RecipientMismatch);
        }
        self.commitments.pin_commitment(commitment)
    }

    pub fn pin_commitment_json(&mut self, commitment_json: &str) -> Result<String, CellError> {
        let commitment: commitment_sync::EdgeCommitmentWire =
            parse_json("edge commitment", commitment_json)?;
        let pinned = self
            .pin_commitment(&commitment)
            .map_err(|err| CellError(err.to_string()))?;
        encode_json("edge commitment", &pinned)
    }

    #[must_use]
    pub fn pinned_commitment(&self) -> Option<commitment_sync::EdgeCommitmentWire> {
        self.commitments.pinned_commitment()
    }

    pub fn pinned_commitment_json(&self) -> Result<String, CellError> {
        encode_json("edge commitment", &self.pinned_commitment())
    }

    pub fn stage_optimistic_intent(
        &mut self,
        request: &commitment_sync::StageIntentRequestWire,
    ) -> Result<commitment_sync::OptimisticIntentWire, commitment_sync::EdgeSyncError> {
        self.commitments.stage_optimistic_intent(request)
    }

    pub fn stage_optimistic_intent_json(
        &mut self,
        request_json: &str,
    ) -> Result<String, CellError> {
        let request: commitment_sync::StageIntentRequestWire =
            parse_json("stage intent", request_json)?;
        let staged = self
            .stage_optimistic_intent(&request)
            .map_err(|err| CellError(err.to_string()))?;
        encode_json("staged intent", &staged)
    }

    #[must_use]
    pub fn pending_intents(&self) -> Vec<commitment_sync::OptimisticIntentWire> {
        self.commitments.pending_intents()
    }

    pub fn pending_intents_json(&self) -> Result<String, CellError> {
        encode_json("pending intents", &self.pending_intents())
    }

    pub fn verify_and_advance_commitment(
        &mut self,
        request: &commitment_sync::SyncAdvanceRequestWire,
    ) -> Result<commitment_sync::SyncAdvanceReportWire, commitment_sync::EdgeSyncError> {
        self.commitments.verify_and_advance(request)
    }

    pub fn verify_and_advance_commitment_json(
        &mut self,
        request_json: &str,
    ) -> Result<String, CellError> {
        let request: commitment_sync::SyncAdvanceRequestWire =
            parse_json("sync advance", request_json)?;
        let report = self
            .verify_and_advance_commitment(&request)
            .map_err(|err| CellError(err.to_string()))?;
        encode_json("sync advance report", &report)
    }

    pub fn discard_pending_intent(
        &mut self,
        intent_id: &str,
    ) -> Result<bool, commitment_sync::EdgeSyncError> {
        self.commitments.discard_pending_intent(intent_id)
    }

    pub fn discard_pending_intent_json(&mut self, intent_id: &str) -> Result<String, CellError> {
        let removed = self
            .discard_pending_intent(intent_id)
            .map_err(|err| CellError(err.to_string()))?;
        encode_json("discarded", &removed)
    }

    pub fn clear_on_session_switch(&mut self) {
        self.commitments.clear_on_session_switch();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Explanation {
    pub code: String,
    pub category: String,
    pub summary: String,
    pub fix: String,
    pub law: Option<String>,
    pub subject: Option<String>,
    pub retryable: bool,
}

pub fn explain_json(refusal: &str) -> Result<String, CellError> {
    let refusal: RefusalV2 = parse_json("refusal", refusal)?;
    if refusal.format != REFUSAL_FORMAT {
        return Err(CellError(format!(
            "refusal: expected {REFUSAL_FORMAT}, got {}",
            refusal.format
        )));
    }
    let explanation = Explanation {
        code: refusal.code,
        category: refusal.category.as_str().to_owned(),
        summary: refusal.message,
        fix: refusal.explanation,
        law: refusal.reason.as_ref().map(|reason| reason.law.clone()),
        subject: refusal.reason.map(|reason| reason.subject),
        retryable: refusal.retryable,
    };
    encode_json("explanation", &explanation)
}
