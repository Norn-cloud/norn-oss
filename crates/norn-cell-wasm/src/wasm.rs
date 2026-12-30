use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Cell(crate::LocalCell);

#[wasm_bindgen]
impl Cell {
    pub fn apply(&mut self, delta_json: &str) -> Result<(), JsError> {
        self.0.apply(delta_json).map_err(JsError::from)
    }

    pub fn query(&self, query_json: &str) -> Result<String, JsError> {
        self.0.query_json(query_json).map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = queryWithToken)]
    pub fn query_with_token(
        &self,
        query_json: &str,
        token_json: &str,
        now_ms: u64,
    ) -> Result<String, JsError> {
        let token = (!token_json.is_empty()).then_some(token_json);
        self.0
            .query_with_token_json(query_json, token, now_ms)
            .map_err(JsError::from)
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "wasm-bindgen passes an optional string by value"
    )]
    pub fn fork(&self, overlay_json: Option<String>) -> Result<Self, JsError> {
        self.0
            .fork_json(overlay_json.as_deref())
            .map(Self)
            .map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = pinCommitment)]
    pub fn pin_commitment(&mut self, commitment_json: &str) -> Result<String, JsError> {
        self.0
            .pin_commitment_json(commitment_json)
            .map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = pinnedCommitment)]
    pub fn pinned_commitment(&self) -> Result<String, JsError> {
        self.0.pinned_commitment_json().map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = stageOptimisticIntent)]
    pub fn stage_optimistic_intent(&mut self, request_json: &str) -> Result<String, JsError> {
        self.0
            .stage_optimistic_intent_json(request_json)
            .map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = pendingIntents)]
    pub fn pending_intents(&self) -> Result<String, JsError> {
        self.0.pending_intents_json().map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = verifyAndAdvanceCommitment)]
    pub fn verify_and_advance_commitment(&mut self, request_json: &str) -> Result<String, JsError> {
        self.0
            .verify_and_advance_commitment_json(request_json)
            .map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = discardPendingIntent)]
    pub fn discard_pending_intent(&mut self, intent_id: &str) -> Result<String, JsError> {
        self.0
            .discard_pending_intent_json(intent_id)
            .map_err(JsError::from)
    }

    #[wasm_bindgen(js_name = clearOnSessionSwitch)]
    pub fn clear_on_session_switch(&mut self) {
        self.0.clear_on_session_switch();
    }
}

#[wasm_bindgen(js_name = loadSnapshot)]
pub fn load_snapshot(definitions_json: &str, snapshot_json: &str) -> Result<Cell, JsError> {
    crate::LocalCell::load(definitions_json, snapshot_json)
        .map(Cell)
        .map_err(JsError::from)
}

#[wasm_bindgen]
#[allow(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes an optional string by value"
)]
pub fn preflight(
    action_msg_json: &str,
    snapshot: &Cell,
    now_ms: u64,
    token_json: Option<String>,
) -> Result<String, JsError> {
    snapshot
        .0
        .preflight_json(action_msg_json, token_json.as_deref(), now_ms)
        .map_err(JsError::from)
}

#[wasm_bindgen]
pub fn explain(refusal_json: &str) -> Result<String, JsError> {
    crate::explain_json(refusal_json).map_err(JsError::from)
}

#[cfg(feature = "conformance")]
#[wasm_bindgen]
pub fn conformance(manifest_json: &str) -> Result<String, JsError> {
    crate::conformance_json(manifest_json).map_err(JsError::from)
}
