/// One phase of Ring-0 artifact-set admission.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum CheckPhase {
    /// Normalize candidate envelopes.
    NormalizeCandidates,
    /// Normalize installed envelopes.
    NormalizeBase,
    /// Check individual candidate envelopes.
    PerArtifact,
    /// Resolve exact artifact dependencies and installation order.
    Resolve,
    /// Check the entity model, slice access, and path equations.
    EntityModel,
    /// Check visibility of resolved references.
    ReferenceScopes,
    /// Check pack instances.
    PackInstances,
    /// Check quantity ledger bindings.
    QuantityLedger,
    /// Check sub-decision closures.
    DecisionClosure,
    /// Check action effects, inputs, and writes.
    Actions,
    /// Check decision lifecycle writes.
    LifecycleWrites,
    /// Check affine and linear consumption.
    Consumption,
    /// Check decision link targets.
    DecisionLinks,
    /// Check trigger and slice bindings.
    RuleBindings,
    /// Check declared source commands.
    SourceCommands,
    /// Check principal input declarations.
    PrincipalInputs,
    /// Check source schemas and mappings, including generated action admission.
    Mappings,
    /// Check classification markings.
    Markings,
    /// Analyze declared normative order.
    DeonticOrder,
    /// Check law declarations and their closure.
    Laws,
    /// Check core preservation across candidate and installed writers.
    CorePreservation,
    /// Check label catalogs and requirements.
    Labels,
    /// Check relational transforms.
    Transforms,
    /// Check model declarations.
    Models,
    /// Check formal verification obligations.
    Formal,
    /// Check unit vocabulary admission.
    Units,
    /// Check classification cycles.
    ConceptCycles,
    /// Check classification declarations.
    Concepts,
    /// Admit `norn.v2/1.0.0` programs and check their information flow.
    V2Programs,
    /// Check declared connector tool effect and reconcile contracts.
    ToolEffects,
    /// Run compulsory `RED-TEAM-1` security checks over effective scoped pools.
    RedTeam,
    /// Merge findings in admission order and deduplicate them.
    Deduplicate,
}

/// An observation at the boundary of a checker phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckPhaseEvent {
    /// The phase is about to run.
    Started,
    /// The phase has returned.
    Finished,
}

/// Receives phase boundaries for one check. The caller supplies its clock and
/// can measure each phase independently. Native worker threads can call the
/// observer concurrently. Skipped phases emit no events, and nested checks
/// are included in the containing phase's duration.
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
