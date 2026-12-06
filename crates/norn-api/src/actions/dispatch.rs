use norn_kernel::LogicalTime;

use super::{ActionQuery, ActionRequest};

/// One action call, as [`super::call_action`] takes it.
pub(crate) struct ActionCall<'a> {
    pub(crate) query: &'a ActionQuery,
    /// The subject the call runs as.
    pub(crate) actor: Option<&'a str>,
    /// S2: the authenticated principal of the request making the call, kept
    /// apart from `actor`: an approval of the call is consumed only when it
    /// is the parked requester. `None` for a call run under recorded
    /// authority (a run's starter), which never consumes an approval.
    pub(crate) principal: Option<&'a norn_cell::flow_run::RunStarter>,
    pub(crate) step: StepDispatch<'a>,
    pub(crate) action_id: &'a str,
    pub(crate) request: &'a ActionRequest,
    pub(crate) now: LogicalTime,
    pub(crate) propose: bool,
}

/// The trusted dispatch of a step's call (S5a and STEP-PIN-1).
#[derive(Clone, Copy)]
pub(crate) enum StepDispatch<'a> {
    Direct,
    Approved(&'a crate::approvals::StepAttempt),
    Pinned {
        attempt: &'a crate::approvals::StepAttempt,
        pin: &'a crate::step_pin::StepActionPin,
    },
}

impl<'a> StepDispatch<'a> {
    pub(crate) fn approved(attempt: Option<&'a crate::approvals::StepAttempt>) -> Self {
        attempt.map_or(Self::Direct, Self::Approved)
    }

    pub(super) fn attempt(self) -> Option<&'a crate::approvals::StepAttempt> {
        match self {
            Self::Direct => None,
            Self::Approved(attempt) | Self::Pinned { attempt, .. } => Some(attempt),
        }
    }

    pub(super) fn pin(self) -> Option<&'a crate::step_pin::StepActionPin> {
        match self {
            Self::Pinned { pin, .. } => Some(pin),
            Self::Approved(_) | Self::Direct => None,
        }
    }
}
