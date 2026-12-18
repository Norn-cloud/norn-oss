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

use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;

use norn_ir::v2::claims::ClaimRef;

pub use authz::{
    Authorize, AuthzKeys, CAPABILITY_FORMAT, Capability, CapabilityToken, Decision, ObjectRef,
    REFRESH, TokenGate, authority, hex,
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
    now_ms: u64,
    scope_key: String,
    version: u64,
    host: SnapshotHost,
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
            now_ms: snapshot.now_ms,
            scope_key: snapshot.scope_key,
            version: snapshot.version,
            host: SnapshotHost::from_rows(snapshot.rows),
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
        query::answer(
            &self.defs,
            &self.host,
            &self.principal,
            &self.scope_key,
            self.version,
            query,
        )
    }

    pub fn query_json(&self, query: &str) -> Result<String, CellError> {
        let query: Query = parse_json("query", query)?;
        encode_json("answer", &self.query(&query))
    }

    #[must_use]
    pub fn fork(&self, overlay: Overlay) -> Self {
        let mut host = self.host.clone();
        query::apply_overlay(&self.defs, &self.principal, &mut host, overlay.rows);
        let mut consumed = self.consumed.clone();
        consumed.extend(overlay.consumed);
        Self {
            defs: Rc::clone(&self.defs),
            principal: self.principal.clone(),
            consumed,
            now_ms: overlay.now_ms.unwrap_or(self.now_ms),
            scope_key: self.scope_key.clone(),
            version: self.version,
            host,
        }
    }

    pub fn fork_json(&self, overlay: Option<&str>) -> Result<Self, CellError> {
        let overlay: Overlay = overlay
            .map(|text| parse_json("overlay", text))
            .transpose()?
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
        let now_ms = now_ms.max(self.now_ms);
        let gate = TokenGate { token, now_ms };
        let ctx = Ctx {
            defs: &self.defs,
            host: &self.host,
            principal: &self.principal,
            consumed: &self.consumed,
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
        let msg: ActionMsg = parse_json("action message", action_msg)?;
        let token: Option<CapabilityToken> = token
            .map(|text| parse_json("capability token", text))
            .transpose()?;
        encode_json("preflight", &self.preflight(&msg, token.as_ref(), now_ms))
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
