#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum CheckPhase {
    NormalizeCandidates,
    NormalizeBase,
    PerArtifact,
    Resolve,
    EntityModel,
    ReferenceScopes,
    PackInstances,
    QuantityLedger,
    DecisionClosure,
    Actions,
    LifecycleWrites,
    Consumption,
    DecisionLinks,
    RuleBindings,
    SourceCommands,
    PrincipalInputs,
    Mappings,
    Markings,
    DeonticOrder,
    Laws,
    CorePreservation,
    Labels,
    Transforms,
    Models,
    Formal,
    Units,
    ConceptCycles,
    Concepts,
    V2Programs,
    ToolEffects,
    RedTeam,
    Deduplicate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckPhaseEvent {
    Started,
    Finished,
}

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
            norn_ir::lap::phase(&phase, f)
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
