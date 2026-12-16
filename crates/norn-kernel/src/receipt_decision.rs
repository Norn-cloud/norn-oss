#![doc = " K7/K5 receipt binding decisions, the pure core of"]
#![doc = " `receipt_binding::bind_receipt` (RECEIPT-AUTH-BIND-1, RECEIPT-CONSUME-1) and"]
#![doc = " of the commit pins an action re-checks (RUN-BIND-1)."]
#![doc = ""]
#![doc = " This file compiles standalone (core only): Charon extracts it with"]
#![doc = " `--start-from` and `verification/kernel-proof-v1/Binding` proves it. Store"]
#![doc = " resolution, receipt digests (`content_digest`, `result_identity`) and"]
#![doc = " summary decoding stay glue in `receipt_binding`."]

#[doc = " The reconciled acceptance a command's state records."]
pub(crate) struct AcceptedPins<D> {
    #[doc = " The accepted receipt's digest."]
    pub(crate) receipt: D,
    #[doc = " The accepted result identity."]
    pub(crate) result_identity: D,
    #[doc = " The generation it was accepted under."]
    pub(crate) generation: u64,
}

#[doc = " A command-result delivery: the only delivery a receipt may consume."]
pub(crate) struct ConsumedResult<C> {
    #[doc = " The command whose result is delivered."]
    pub(crate) command: C,
    #[doc = " The generation it was performed under."]
    pub(crate) generation: u64,
}

#[doc = " Everything `bind_receipt` compares: the requested reference, the"]
#[doc = " authenticated receipt, the persisted result record, and the command state."]
pub(crate) struct BindingPins<D, C> {
    #[doc = " The digest the action's input names."]
    pub(crate) requested: D,
    #[doc = " The receipt's content digest."]
    pub(crate) receipt_digest: D,
    #[doc = " The receipt's result identity."]
    pub(crate) receipt_result_identity: D,
    #[doc = " The receipt's command."]
    pub(crate) receipt_command: C,
    #[doc = " The receipt's run generation."]
    pub(crate) receipt_generation: u64,
    #[doc = " The receipt's attempt."]
    pub(crate) receipt_attempt: u32,
    #[doc = " The receipt digest the result record pins."]
    pub(crate) record_receipt: D,
    #[doc = " The result identity the result record pins."]
    pub(crate) record_result_identity: D,
    #[doc = " The result record's command."]
    pub(crate) record_command: C,
    #[doc = " The result record's generation."]
    pub(crate) record_generation: u64,
    #[doc = " The result record's attempt."]
    pub(crate) record_attempt: u32,
    #[doc = " The command state's current generation."]
    pub(crate) state_generation: u64,
    #[doc = " Whether the command was cancelled."]
    pub(crate) state_cancelled: bool,
    #[doc = " The delivery the acceptance consumes, when it is a command result."]
    pub(crate) consumed: Option<ConsumedResult<C>>,
    #[doc = " The command state's accepted result, if any."]
    pub(crate) accepted: Option<AcceptedPins<D>>,
}

#[doc = " RECEIPT-CONSUME-1: the delivery consumed is this command's result at the"]
#[doc = " record's generation."]
fn delivery_is_result<D, C: PartialEq>(pins: &BindingPins<D, C>) -> bool {
    match &pins.consumed {
        Some(consumed) => {
            consumed.command == pins.record_command && consumed.generation == pins.record_generation
        }
        None => false,
    }
}

#[doc = " The command state accepted exactly this receipt and result at the"]
#[doc = " record's generation."]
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

#[doc = " RECEIPT-AUTH-BIND-1: the receipt binds only when the requested, receipt,"]
#[doc = " record and accepted digests agree, the result identities agree, command,"]
#[doc = " generation and attempt agree, the command is not cancelled, and the"]
#[doc = " delivery consumed is this command's result at this generation"]
#[doc = " (RECEIPT-CONSUME-1)."]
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

#[doc = " The pins an action checks on a bound receipt before consuming it."]
pub(crate) struct CommitPins<D, R> {
    #[doc = " The manifest the receipt executed."]
    pub(crate) manifest: D,
    #[doc = " The manifest the action's acceptance declares."]
    pub(crate) declared_manifest: D,
    #[doc = " The run the receipt was dispatched under."]
    pub(crate) run: R,
    #[doc = " The run the action targets."]
    pub(crate) target: R,
    #[doc = " The receipt's run generation."]
    pub(crate) run_generation: u64,
    #[doc = " The result record's generation."]
    pub(crate) record_generation: u64,
    #[doc = " The command state's generation."]
    pub(crate) state_generation: u64,
}

#[doc = " Why a bound receipt does not bind the action's commit."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommitPinRefusal {
    #[doc = " The receipt executed another manifest than the one declared."]
    ManifestMismatch,
    #[doc = " The receipt belongs to another run or generation."]
    RunMismatch,
}

#[doc = " RUN-BIND-1: a receipt binds exactly its commit. The manifest is checked"]
#[doc = " first, then the run, then the record's and state's generations."]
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
