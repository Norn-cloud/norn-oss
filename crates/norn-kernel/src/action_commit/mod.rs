#![doc = " The v2 action-commit pipeline (`@norn/authoring/v2`, `norn.v2/1.0.0`)."]
#![doc = ""]
#![doc = " Binds and authorizes declared rows, clears IFC labels before guards or"]
#![doc = " claims answer, verifies lifecycles and write laws, and commits through"]
#![doc = " [`CellHost::commit_v2`] with read, link, predicate, and claim CAS fences."]

mod approval;
#[allow(
    dead_code,
    reason = "Verus-verified IFC core retained for nightly proofs"
)]
mod ifc_core;
mod receipt;
#[allow(
    clippy::too_many_lines,
    reason = "wire codec retained for v2 ActionCallRecord"
)]
mod record_codec;
mod series;
mod types;
pub mod v2_claims;
pub mod v2_commit;
#[allow(
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "preserve untouched v2_exec.rs, v2_effects.rs, v2_rules.rs across Wave C2b"
)]
pub mod v2_exec;
pub mod v2_labels;
pub mod v2_lcwa;
mod v2_lcwa_core;
#[allow(dead_code, reason = "preserve untouched v2_live.rs across Wave C2b")]
mod v2_live;
pub mod v2_row_laws;
pub mod v2_witness;

use crate::cell_host::{CellHost, FactState};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::replay_decision::{
    Recorded, ReplayDecision, ReplaySlot, classify_replay_slot, decide_replay,
};

pub use approval::{
    Prepared, PreparedIntent, independent_accountable_people, retained_person_matches,
    validate_accountable_person,
};
pub use types::{
    ACTION_CALL_TYPE, ACTION_EFFECT_MUTATE_PARENT_WITH_ROWS, ActionArtifactAttribution,
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallAttribution, ActionCallRecord,
    ActionDenial, ActionDerivedValue, ActionOutcome, ActionParameterPin, ActionPreconditionOutcome,
    ActionPrincipalInputs, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
    ActionReferenceReads, ActionRefusal, ActionWriteLineage, ClaimBinding,
    NamingSeriesInspectionRequest, OWNED_ROWS_TYPE, WriteValueReads, owned_rows_manifest_key,
};

#[doc = " Commits one authorized v2 action call."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " An [`ActionRefusal`]; nothing was committed."]
pub fn commit_action<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Result<ActionOutcome, ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<crate::cell_host::JsonObject>,
    H::Input: From<crate::cell_host::JsonObject>,
{
    if v2_exec::declares_v2(call) {
        return v2_exec::commit_v2_action(host, catalog, call, authorizer, None);
    }
    Err(ActionRefusal::UnsupportedEffect {
        action_id: call.action.action_id.clone(),
    })
}

#[doc = " Run a native v2 action through the intent fence without committing effects."]
#[doc = " An identical, authorized replay is also admissible."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns the same refusal as execution up to the commit boundary."]
pub fn preflight_action<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Result<(), ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<crate::cell_host::JsonObject>,
    H::Input: From<crate::cell_host::JsonObject>,
{
    if !v2_exec::declares_v2(call) {
        return Err(ActionRefusal::UnsupportedEffect {
            action_id: call.action.action_id.clone(),
        });
    }
    let mut captured = None;
    match v2_exec::commit_v2_action(host, catalog, call, authorizer, Some(&mut captured)) {
        Err(ActionRefusal::TargetNotFound) if captured.is_some() => Ok(()),
        result => result.map(|_| ()),
    }
}

fn host_failure<X>(error: X) -> ActionRefusal<X> {
    ActionRefusal::Decision(DecisionRefusal::Host(error))
}

fn append_command_events(
    events: &mut Vec<FactEvent>,
    effects: &[crate::effect::Effect<crate::cell_host::JsonObject, crate::cell_host::JsonObject>],
    action_call: &str,
) {
    for effect in effects {
        if let crate::effect::Effect::Perform(command) = effect {
            events.push(FactEvent::CommandEnqueued {
                command_id: command.id.0.clone(),
                generation: command.generation.0,
                idempotency_key: command.idempotency_key.0.clone(),
                action_call: action_call.to_owned(),
                payload: command.payload.clone(),
            });
        }
    }
}

#[cfg(test)]
fn replay_slot_occupied(state: &FactState) -> bool {
    !matches!(
        classify_replay_slot(state.version.0, state.exists()),
        ReplaySlot::Empty
    )
}

fn recorded_call(state: &FactState) -> Recorded<ActionCallRecord> {
    match classify_replay_slot(state.version.0, state.exists()) {
        ReplaySlot::Empty => Recorded::Empty,
        ReplaySlot::Unreadable => Recorded::Unreadable,
        ReplaySlot::Present => state
            .values
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .map_or(Recorded::Unreadable, Recorded::Record),
    }
}

#[doc = " The replay of an already committed call under the same key, or `None`"]
#[doc = " when no call was committed under it."]
fn replay<X>(
    recorded: &FactState,
    call: &ActionCallRecord,
    key: &str,
) -> Result<Option<ActionOutcome>, ActionRefusal<X>> {
    match decide_replay(recorded_call(recorded), call) {
        ReplayDecision::Fresh => Ok(None),
        ReplayDecision::Replay(record) => Ok(Some(ActionOutcome::Replayed { record })),
        ReplayDecision::Conflict => Err(ActionRefusal::IdempotencyConflict {
            key: key.to_owned(),
        }),
    }
}

#[cfg(test)]
#[test]
fn replay_refuses_a_deleted_call_record() {
    use norn_testkit::hegel::{Hegel, generators as gs};
    Hegel::new(|tc| {
        let prior = tc.draw(gs::integers::<u64>().min_value(1));
        let call: ActionCallRecord = serde_json::from_str(
            r#"{"actionId":"test.close","object":{"objectType":"test.Item","key":"one"},
            "input":{},"actor":"operator","turn":"one","transition":"close","from":"open","to":"closed"}"#,
        )
        .unwrap();
        let [deleted, absent] = [prior, 0].map(|version| FactState {
            version: crate::cell_host::FactVersion(version),
            values: None,
        });
        assert!(replay_slot_occupied(&deleted));
        assert!(!replay_slot_occupied(&absent));
        assert!(
            matches!(replay::<()>(&deleted, &call, "key"), Err(ActionRefusal::IdempotencyConflict { key }) if key == "key")
        );
    })
    .run();
}

#[cfg(test)]
mod stub {
    use crate::cell_host::{
        CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactState,
        FactVersion, LinkKey, LinkState, Observed, Performed,
    };
    use std::{collections::BTreeSet, fmt::Error as E};
    pub(super) struct Stub {
        pub(super) v2: bool,
        pub(super) marked: &'static str,
    }
    pub(super) const NULL: Stub = Stub {
        v2: false,
        marked: "",
    };
    impl CellHost for Stub {
        type Event = ();
        type Command = ();
        type Input = ();
        type Error = E;
        fn load(&self, _: &FactKey) -> Result<FactState, E> {
            Ok(FactState::default())
        }
        fn supports_v2_commit(&self) -> bool {
            self.v2
        }
        fn load_link(&self, _: &LinkKey) -> Result<LinkState, E> {
            Ok(LinkState::default())
        }
        fn publish(&mut self, _: &CommitReceipt) -> Result<(), E> {
            Ok(())
        }
        fn commit(&mut self, _: CellCommit<(), (), ()>) -> Result<CommitReceipt, CommitError<E>> {
            Err(CommitError::ObservationAuthorization)
        }
        fn perform(&mut self) -> Result<Option<Performed<()>>, E> {
            Ok(None)
        }
        fn observe(&mut self) -> Result<Option<Observed<()>>, E> {
            Ok(None)
        }
        fn clock(&mut self) -> Result<Option<DueTimer<()>>, E> {
            Ok(None)
        }
        fn fact_property_markings(
            &self,
            key: &FactKey,
            _: FactVersion,
            _: Option<&[&str]>,
        ) -> Result<Option<BTreeSet<String>>, E> {
            Ok(Some(
                (key.key == self.marked)
                    .then(|| "pii.salary".to_owned())
                    .into_iter()
                    .collect(),
            ))
        }
    }
}
