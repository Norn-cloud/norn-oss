use std::collections::BTreeMap;

use norn_cell::{engine::SqlEngine, flow_run::RunStarter};
use norn_ir::{RuntimeObject, RuntimeValue};

use crate::refusal::Refusal;

/// A parked call: what the requester asked, admitted and authorized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParkedCall {
    pub(crate) action: String,
    pub(crate) input: RuntimeObject,
    pub(crate) idempotency_key: String,
    pub(crate) requester: RunStarter,
    pub(crate) binding: ParkedBinding,
    /// S6b: the flow step attempt waiting on this call when it parked, if
    /// one was. Its approval runs it only while that attempt waits.
    pub(crate) attempt: Option<StepAttempt>,
    /// Optional provenance trace context carried by the call when it parked.
    pub(crate) trace: Option<norn_ir::TraceContext>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParkedBinding {
    /// APPROVAL-REVISION-1: the digest of the action's definition the call
    /// was admitted under; empty for a call parked before digests were bound,
    /// which matches no definition.
    pub(crate) action_digest: String,
    /// APPROVAL-PIN-1: the definitions version the requester pinned the call
    /// to (`?version=`), if any. Its approval commits it only while that
    /// version is still active (`defs.stale` otherwise).
    pub(crate) definitions_version: Option<u64>,
    /// AUTH-INDEPENDENT-PERSON: the prepared-intent digest of the
    /// commit the call would make when it parked: what its approval is
    /// granted for. `None` for a call parked before intents were bound,
    /// whose approval runs nothing ([`super::approved_intent`]).
    pub(crate) intent_digest: Option<String>,
}

/// S6b: one flow step attempt making an action call: its run and its parked
/// `norn.action@1` command at that generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepAttempt {
    pub(crate) run_id: String,
    pub(crate) command: String,
    pub(crate) generation: u64,
}

impl StepAttempt {
    pub(super) fn decode(value: &RuntimeValue) -> Option<Self> {
        let text = |name: &str| {
            value
                .get(name)
                .and_then(RuntimeValue::as_str)
                .map(str::to_owned)
        };
        Some(Self {
            run_id: text("runId")?,
            command: text("command")?,
            generation: norn_ir::runtime::decode(value.get("generation")?).ok()?,
        })
    }

    pub(super) fn encode(&self) -> Result<RuntimeValue, Refusal> {
        Ok(RuntimeValue::Object(BTreeMap::from([
            (
                "runId".to_owned(),
                RuntimeValue::String(self.run_id.clone()),
            ),
            (
                "command".to_owned(),
                RuntimeValue::String(self.command.clone()),
            ),
            (
                "generation".to_owned(),
                norn_ir::runtime::encode(&self.generation).map_err(Refusal::host)?,
            ),
        ])))
    }

    /// Whether this attempt still waits: its command is parked at its
    /// generation with no result recorded.
    pub(crate) fn waiting<E: SqlEngine>(
        &self,
        store: &norn_cell::HostStore<E>,
    ) -> Result<bool, Refusal> {
        Ok(store
            .read()
            .pending_command(&self.command)
            .map_err(Refusal::host)?
            .is_some_and(|row| row.command.generation == self.generation && row.result.is_none()))
    }
}

/// A parked call as its decision carries it: the approval that held it and
/// the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldCall {
    /// The approval definition that gated it.
    pub(crate) definition: String,
    /// That definition's revision.
    pub(crate) revision: u64,
    /// The call.
    pub(crate) call: ParkedCall,
}
