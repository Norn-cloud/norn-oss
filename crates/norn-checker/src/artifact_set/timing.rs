#[doc = " One phase of Ring-0 artifact-set admission."]
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum CheckPhase {
    #[doc = " Normalize candidate envelopes."]
    NormalizeCandidates,
    #[doc = " Normalize installed envelopes."]
    NormalizeBase,
    #[doc = " Check individual candidate envelopes."]
    PerArtifact,
    #[doc = " Resolve exact artifact dependencies and installation order."]
    Resolve,
    #[doc = " Check the entity model, slice access, and path equations."]
    EntityModel,
    #[doc = " Check visibility of resolved references."]
    ReferenceScopes,
    #[doc = " Check pack instances."]
    PackInstances,
    #[doc = " Check quantity ledger bindings."]
    QuantityLedger,
    #[doc = " Check sub-decision closures."]
    DecisionClosure,
    #[doc = " Check action effects, inputs, and writes."]
    Actions,
    #[doc = " Check decision lifecycle writes."]
    LifecycleWrites,
    #[doc = " Check affine and linear consumption."]
    Consumption,
    #[doc = " Check decision link targets."]
    DecisionLinks,
    #[doc = " Check trigger and slice bindings."]
    RuleBindings,
    #[doc = " Check declared source commands."]
    SourceCommands,
    #[doc = " Check principal input declarations."]
    PrincipalInputs,
    #[doc = " Check source schemas and mappings, including generated action admission."]
    Mappings,
    #[doc = " Check classification markings."]
    Markings,
    #[doc = " Analyze declared normative order."]
    DeonticOrder,
    #[doc = " Check law declarations and their closure."]
    Laws,
    #[doc = " Check core preservation across candidate and installed writers."]
    CorePreservation,
    #[doc = " Check label catalogs and requirements."]
    Labels,
    #[doc = " Check relational transforms."]
    Transforms,
    #[doc = " Check model declarations."]
    Models,
    #[doc = " Check formal verification obligations."]
    Formal,
    #[doc = " Check unit vocabulary admission."]
    Units,
    #[doc = " Check classification cycles."]
    ConceptCycles,
    #[doc = " Check classification declarations."]
    Concepts,
    #[doc = " Admit `norn.v2/1.0.0` programs and check their information flow."]
    V2Programs,
    #[doc = " Check declared connector tool effect and reconcile contracts."]
    ToolEffects,
    #[doc = " Run compulsory `RED-TEAM-1` security checks over effective scoped pools."]
    RedTeam,
    #[doc = " Merge findings in admission order and deduplicate them."]
    Deduplicate,
}

#[doc = " An observation at the boundary of a checker phase."]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckPhaseEvent {
    #[doc = " The phase is about to run."]
    Started,
    #[doc = " The phase has returned."]
    Finished,
}

#[doc = " Receives phase boundaries for one check. The caller supplies its clock and"]
#[doc = " can measure each phase independently. Native worker threads can call the"]
#[doc = " observer concurrently. Skipped phases emit no events, and nested checks"]
#[doc = " are included in the containing phase's duration."]
pub type CheckObserver<'a> = dyn Fn(CheckPhase, CheckPhaseEvent) + Sync + 'a;

#[derive(Clone, Copy)]
pub(super) struct Observe<'a>(pub(super) Option<&'a CheckObserver<'a>>);

impl Observe<'_> {
    pub(super) fn run<T>(self, phase: CheckPhase, f: impl FnOnce() -> T) -> T {
        if let Some(observer) = self.0 {
            observer(phase, CheckPhaseEvent::Started);
            let result = f();
            observer(phase, CheckPhaseEvent::Finished);
            result
        } else {
            f()
        }
    }

    pub(super) fn when<T: Default>(
        self,
        required: bool,
        phase: CheckPhase,
        f: impl FnOnce() -> T,
    ) -> T {
        if required {
            self.run(phase, f)
        } else {
            T::default()
        }
    }
}
