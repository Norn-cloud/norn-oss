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
mod v2_live;
pub mod v2_row_laws;
pub mod v2_witness;

use crate::cell_host::CellHost;
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};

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
        return v2_exec::commit_v2_action(host, catalog, call, authorizer, None, None);
    }
    Err(ActionRefusal::UnsupportedEffect {
        action_id: call.action.action_id.clone(),
    })
}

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
    match v2_exec::commit_v2_action(host, catalog, call, authorizer, Some(&mut captured), None) {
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
mod stub {
    use crate::cell_host::{
        CellCommit, CellHost, CommitError, CommitReceipt, DueTimer, FactKey, FactState,
        FactVersion, LinkKey, LinkState, Observed, Performed,
    };
    use std::{collections::BTreeSet, fmt::Error as E};
    pub(super) struct Stub {
        pub(super) v2: bool,
        pub(super) marked: &'static str,
        pub(super) recorded: Option<FactState>,
    }
    pub(super) const NULL: Stub = Stub {
        v2: false,
        marked: "",
        recorded: None,
    };
    impl CellHost for Stub {
        type Event = ();
        type Command = ();
        type Input = ();
        type Error = E;
        fn load(&self, _: &FactKey) -> Result<FactState, E> {
            Ok(self.recorded.clone().unwrap_or_default())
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
