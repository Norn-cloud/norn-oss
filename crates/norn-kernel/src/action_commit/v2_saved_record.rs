use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;

use super::saved_input::{
    SavedInputPolicy, SavedProtection, SavedSources, public, saved_call_protections,
};
use crate::action_commit::types::ActionCallRecord;
use crate::cell_host::{FactKey, JsonObject};
use crate::result_reconciliation::CommandState;
use crate::system_types::KernelRecordKind;

const RULE_RUN_TYPE: &str = "norn.RuleRun";

type Protections = BTreeMap<&'static str, SavedProtection>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedRecord {
    ActionCall,
    OwnedRows,
    FunctionCommand,
    RuleRun,
}

impl SavedRecord {
    #[must_use]
    pub fn from_name(object_type: &str) -> Option<Self> {
        if object_type == RULE_RUN_TYPE {
            return Some(Self::RuleRun);
        }
        match KernelRecordKind::from_name(object_type)? {
            KernelRecordKind::ActionCall => Some(Self::ActionCall),
            KernelRecordKind::OwnedRows => Some(Self::OwnedRows),
            KernelRecordKind::FunctionCommand => Some(Self::FunctionCommand),
            KernelRecordKind::ObservedTombstone
            | KernelRecordKind::ObservedSource
            | KernelRecordKind::NamingSeriesCounter
            | KernelRecordKind::PendingLinks => None,
        }
    }

    #[must_use]
    pub fn protections(
        self,
        values: &JsonObject,
        policy: Option<&SavedInputPolicy>,
    ) -> Protections {
        match self {
            Self::ActionCall => ActionCallRecord::from_values(values)
                .map(|call| {
                    let flow = policy.and_then(|policy| policy.flow(&call.action_id));
                    saved_call_protections(&call, flow)
                })
                .unwrap_or_default(),
            Self::OwnedRows => owned_rows(values, policy.is_some()),
            Self::FunctionCommand => BTreeMap::from([("state", command_state(values))]),
            Self::RuleRun => BTreeMap::new(),
        }
    }
}

fn owned_rows(values: &JsonObject, proven: bool) -> Protections {
    let text = |name: &str| values.get(name).and_then(RuntimeValue::as_str);
    let parent = text("parentType")
        .zip(text("parentKey"))
        .filter(|_| proven)
        .map_or(SavedProtection::Unknown, |(object_type, key)| {
            SavedProtection::Inherited(SavedSources {
                rows: BTreeSet::from([FactKey::new(object_type, key)]),
                ..SavedSources::default()
            })
        });
    BTreeMap::from([
        ("parentType", SavedProtection::Public),
        ("collectionId", SavedProtection::Public),
        ("parentKey", parent),
        ("rowIds", SavedProtection::Unknown),
    ])
}

fn command_state(values: &JsonObject) -> SavedProtection {
    let state = values
        .get("state")
        .and_then(|state| norn_ir::runtime::decode::<CommandState>(state).ok());
    if let Some(CommandState {
        generation,
        cancelled,
        accepted: None,
        reschedules,
    }) = state
    {
        public(&(generation, cancelled, reschedules))
    } else {
        SavedProtection::Unknown
    }
}
