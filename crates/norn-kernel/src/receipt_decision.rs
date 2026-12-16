pub(crate) struct AcceptedPins<D> {
    pub(crate) receipt: D,
    pub(crate) result_identity: D,
    pub(crate) generation: u64,
}

pub(crate) struct ConsumedResult<C> {
    pub(crate) command: C,
    pub(crate) generation: u64,
}

pub(crate) struct BindingPins<D, C> {
    pub(crate) requested: D,
    pub(crate) receipt_digest: D,
    pub(crate) receipt_result_identity: D,
    pub(crate) receipt_command: C,
    pub(crate) receipt_generation: u64,
    pub(crate) receipt_attempt: u32,
    pub(crate) record_receipt: D,
    pub(crate) record_result_identity: D,
    pub(crate) record_command: C,
    pub(crate) record_generation: u64,
    pub(crate) record_attempt: u32,
    pub(crate) state_generation: u64,
    pub(crate) state_cancelled: bool,
    pub(crate) consumed: Option<ConsumedResult<C>>,
    pub(crate) accepted: Option<AcceptedPins<D>>,
}

fn delivery_is_result<D, C: PartialEq>(pins: &BindingPins<D, C>) -> bool {
    match &pins.consumed {
        Some(consumed) => {
            consumed.command == pins.record_command && consumed.generation == pins.record_generation
        }
        None => false,
    }
}

fn state_accepted<D: PartialEq, C>(pins: &BindingPins<D, C>) -> bool {
    match &pins.accepted {
        Some(accepted) => {
            accepted.receipt == pins.receipt_digest
                && accepted.result_identity == pins.receipt_result_identity
                && accepted.generation == pins.record_generation
        }
        None => false,
    }
}

pub(crate) fn pins_bind<D: PartialEq, C: PartialEq>(pins: &BindingPins<D, C>) -> bool {
    pins.receipt_digest == pins.requested
        && pins.receipt_digest == pins.record_receipt
        && pins.receipt_result_identity == pins.record_result_identity
        && pins.record_command == pins.receipt_command
        && pins.record_generation == pins.receipt_generation
        && pins.record_attempt == pins.receipt_attempt
        && pins.state_generation == pins.record_generation
        && delivery_is_result(pins)
        && !pins.state_cancelled
        && state_accepted(pins)
}

pub(crate) struct CommitPins<D, R> {
    pub(crate) manifest: D,
    pub(crate) declared_manifest: D,
    pub(crate) run: R,
    pub(crate) target: R,
    pub(crate) run_generation: u64,
    pub(crate) record_generation: u64,
    pub(crate) state_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitPinRefusal {
    ManifestMismatch,
    RunMismatch,
}

pub(crate) fn commit_pins_bind<D: PartialEq, R: PartialEq>(
    pins: &CommitPins<D, R>,
) -> Result<(), CommitPinRefusal> {
    let manifest_bound = pins.manifest == pins.declared_manifest;
    if !manifest_bound {
        return Err(CommitPinRefusal::ManifestMismatch);
    }
    let run_bound = pins.run == pins.target;
    if !run_bound {
        return Err(CommitPinRefusal::RunMismatch);
    }
    let generation_bound = pins.record_generation == pins.run_generation
        && pins.state_generation == pins.run_generation;
    if !generation_bound {
        return Err(CommitPinRefusal::RunMismatch);
    }
    Ok(())
}
