#![forbid(unsafe_code)]

mod authz;
mod decide;
mod defs;
#[cfg(not(target_arch = "wasm32"))]
mod issuer;
mod snapshot;
mod values;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

use std::collections::BTreeMap;
use std::fmt;

pub use authz::{
    Authorize, AuthzKeys, CAPABILITY_FORMAT, Capability, CapabilityToken, Decision, ObjectRef,
    REFRESH, TokenGate, hex,
};
pub use decide::{
    ActionMsg, Change, Commit, Ctx, Decided, MaskedField, Preflight, Preview, Principal,
    REFUSAL_FORMAT, RefusalV2, RevealPrompt, decide,
};
pub use defs::{Definitions, DefsError, FUEL_BUDGET};
#[cfg(not(target_arch = "wasm32"))]
pub use issuer::{Grant, IssueError, Policies};
use norn_core::{CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::Number;
use norn_expr::lower_core::lower_core_source;
use norn_ir::v2::core::{ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
pub use snapshot::{Delta, ReadOnly, Row, Snapshot, SnapshotHost};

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
    defs: Definitions,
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
            defs,
            snapshot,
            host,
        })
    }

    pub fn apply(&mut self, delta: &str) -> Result<(), CellError> {
        let delta: Delta = serde_json::from_str(delta).map_err(|e| input_error("delta", e))?;
        self.snapshot.apply(delta);
        self.host = self.snapshot.host();
        Ok(())
    }

    #[must_use]
    pub fn preflight(&self, msg: &ActionMsg, token: Option<&CapabilityToken>) -> Preflight {
        let gate = TokenGate {
            token,
            now_ms: self.snapshot.now_ms,
        };
        let ctx = Ctx {
            defs: &self.defs,
            host: &self.host,
            principal: &self.snapshot.principal,
            consumed: &self.snapshot.consumed,
            now_ms: self.snapshot.now_ms,
            authz: &gate,
        };
        decide(&ctx, msg).preflight
    }

    pub fn preflight_json(
        &self,
        action_msg: &str,
        token: Option<&str>,
    ) -> Result<String, CellError> {
        let msg: ActionMsg =
            serde_json::from_str(action_msg).map_err(|e| input_error("action message", e))?;
        let token: Option<CapabilityToken> = token
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| input_error("capability token", e))?;
        serde_json::to_string(&self.preflight(&msg, token.as_ref()))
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

#[derive(Deserialize)]
struct Manifest {
    parity: Vec<ParityRow>,
    unsupported: Vec<UnsupportedRow>,
}

#[derive(Deserialize)]
struct ParityRow {
    source: String,
    c: Option<i64>,
}

#[derive(Deserialize)]
struct UnsupportedRow {
    source: String,
}

pub fn conformance_json(manifest: &str) -> Result<String, CellError> {
    let manifest: Manifest =
        serde_json::from_str(manifest).map_err(|e| input_error("manifest", e))?;
    let columns: BTreeMap<String, CoreType> = serde_json::from_value(json!({
        "a": {"kind": "int", "lo": -10, "hi": 10},
        "b": {"kind": "decimal", "scale": 2, "lo": "-100.00", "hi": "100.00"},
        "c": {"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 9}},
    }))
    .map_err(|e| input_error("columns", e))?;
    let mut parity = Vec::new();
    for row in &manifest.parity {
        parity.push(json!({"source": row.source, "value": core_row(&row.source, row.c, &columns)}));
    }
    let unsupported: Vec<Json> = manifest
        .unsupported
        .iter()
        .map(|row| {
            let construct = lower_core_source(&row.source, "root", &columns)
                .err()
                .map(|e| e.construct);
            json!({"source": row.source, "construct": construct})
        })
        .collect();
    serde_json::to_string(&json!({"parity": parity, "unsupported": unsupported}))
        .map_err(|e| input_error("conformance", e))
}

fn core_row(source: &str, c: Option<i64>, columns: &BTreeMap<String, CoreType>) -> Json {
    let env = CoreEnv {
        aliases: BTreeMap::from([("row".to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    let path = |property: &str| -> Option<ReadPath> {
        serde_json::from_value(json!({"alias": "root", "property": property})).ok()
    };
    let run = || -> Option<Json> {
        let core = admit_core(
            lower_core_source(source, "root", columns).ok()?.program,
            &env,
        )
        .ok()?;
        let mut reads = BTreeMap::from([
            (path("a")?, Value::Int(3)),
            (path("b")?, Value::Dec(Dec::parse("1.25")?)),
        ]);
        if let Some(n) = c {
            reads.insert(path("c")?, Value::Int(n));
        }
        let inputs = ValidatedInputs::new(&core, Vec::new(), reads).ok()?;
        let EvalExit::Value(value) = eval(&core, &inputs).ok()?.exit else {
            return None;
        };
        Some(match value {
            Value::Int(n) => json!(n.to_string()),
            Value::Dec(d) => json!(d.to_string().parse::<Number>().ok()?.as_str()),
            Value::Bool(b) => json!(b),
            Value::None => Json::Null,
            Value::Text(_)
            | Value::Date(_)
            | Value::Instant(_)
            | Value::Duration(_)
            | Value::Some(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Json(_) => json!({"unexpected": format!("{value:?}")}),
        })
    };
    run().unwrap_or_else(|| json!({"refused": source}))
}
