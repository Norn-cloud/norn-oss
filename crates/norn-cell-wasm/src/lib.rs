#![forbid(unsafe_code)]

mod authz;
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

use std::fmt;
use std::rc::Rc;

pub use authz::{
    Authorize, AuthzKeys, CAPABILITY_FORMAT, Capability, CapabilityToken, Decision, ObjectRef,
    REFRESH, TokenGate, authority, hex,
};
#[cfg(any(feature = "conformance", not(target_arch = "wasm32")))]
pub use conformance::conformance_json;
pub use decide::{
    ActionMsg, Change, Commit, Ctx, Decided, MaskedField, Preflight, Preview, Principal,
    REFUSAL_FORMAT, RefusalV2, RevealPrompt, decide,
};
pub use defs::{Definitions, DefsError, FUEL_BUDGET};
#[cfg(not(target_arch = "wasm32"))]
pub use issuer::{Grant, IssueError, Policies};
pub use query::{Answer, Overlay, Patch, Query, QueryRow};
use serde::{Deserialize, Serialize};
pub use snapshot::{Delta, DeltaRefused, ReadOnly, Row, Snapshot, SnapshotHost};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellError(pub String);

impl fmt::Display for CellError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CellError {}

fn input_error(what: &str, error: impl fmt::Display) -> CellError {
    CellError(format!("{what}: {error}"))
}

pub struct LocalCell {
    defs: Rc<Definitions>,
    snapshot: Snapshot,
    host: SnapshotHost,
}

impl LocalCell {
    pub fn load(definitions: &str, snapshot: &str) -> Result<Self, CellError> {
        let defs =
            Definitions::from_json(definitions).map_err(|e| input_error("definitions", e))?;
        let snapshot: Snapshot =
            serde_json::from_str(snapshot).map_err(|e| input_error("snapshot", e))?;
        let host = snapshot.host();
        Ok(Self {
            defs: Rc::new(defs),
            snapshot,
            host,
        })
    }

    pub fn apply_delta(&mut self, delta: Delta) -> Result<(), DeltaRefused> {
        self.snapshot.apply(delta)?;
        self.host = self.snapshot.host();
        Ok(())
    }

    pub fn apply(&mut self, delta: &str) -> Result<(), CellError> {
        let delta: Delta = serde_json::from_str(delta).map_err(|e| input_error("delta", e))?;
        self.apply_delta(delta)
            .map_err(|refused| CellError(refused.to_string()))
    }

    #[must_use]
    pub fn query(&self, query: &Query) -> Answer {
        query::answer(&self.defs, &self.snapshot, query)
    }

    pub fn query_json(&self, query: &str) -> Result<String, CellError> {
        let query: Query = serde_json::from_str(query).map_err(|e| input_error("query", e))?;
        serde_json::to_string(&self.query(&query)).map_err(|e| input_error("answer", e))
    }

    #[must_use]
    pub fn fork(&self, overlay: Overlay) -> Self {
        let snapshot = query::overlaid(&self.defs, &self.snapshot, overlay);
        let host = snapshot.host();
        Self {
            defs: Rc::clone(&self.defs),
            snapshot,
            host,
        }
    }

    pub fn fork_json(&self, overlay: Option<&str>) -> Result<Self, CellError> {
        let overlay: Overlay = overlay
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| input_error("overlay", e))?
            .unwrap_or_default();
        Ok(self.fork(overlay))
    }

    #[must_use]
    pub fn preflight(
        &self,
        msg: &ActionMsg,
        token: Option<&CapabilityToken>,
        now_ms: u64,
    ) -> Preflight {
        let now_ms = now_ms.max(self.snapshot.now_ms);
        let gate = TokenGate { token, now_ms };
        let ctx = Ctx {
            defs: &self.defs,
            host: &self.host,
            principal: &self.snapshot.principal,
            consumed: &self.snapshot.consumed,
            now_ms,
            authz: &gate,
        };
        decide(&ctx, msg).preflight
    }

    pub fn preflight_json(
        &self,
        action_msg: &str,
        token: Option<&str>,
        now_ms: u64,
    ) -> Result<String, CellError> {
        let msg: ActionMsg =
            serde_json::from_str(action_msg).map_err(|e| input_error("action message", e))?;
        let token: Option<CapabilityToken> = token
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| input_error("capability token", e))?;
        serde_json::to_string(&self.preflight(&msg, token.as_ref(), now_ms))
            .map_err(|e| input_error("preflight", e))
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
    let refusal: RefusalV2 =
        serde_json::from_str(refusal).map_err(|e| input_error("refusal", e))?;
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
    serde_json::to_string(&explanation).map_err(|e| input_error("explanation", e))
}
