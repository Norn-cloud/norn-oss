use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use norn_kernel::{
    ActionDecisionTrace, ApprovalTrace, DecisionObserver, ImmutableRefusalTrace, LawTrace,
    LifecycleTrace, PreconditionTrace,
};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum AuthzTrace {
    Matched {
        policy_id: String,
        rule_id: String,
        conditions: Vec<&'static str>,
    },
    UngovernedRoleFallback {
        role: String,
    },
    UncheckedAction,
    RuleDenied {
        policy_id: String,
        rule_id: String,
        reason: &'static str,
    },
    Denied {
        reason: String,
        principal: Option<String>,
        roles: Vec<String>,
    },
}

thread_local! {
    static POLICY: RefCell<Option<Vec<AuthzTrace>>> = const { RefCell::new(None) };
}

pub(super) fn record(trace: impl FnOnce() -> AuthzTrace) {
    POLICY.with(|slot| {
        if let Some(traces) = slot.borrow_mut().as_mut() {
            traces.push(trace());
        }
    });
}

pub(super) fn record_denied(
    reason: &str,
    actor: Option<&super::policy::LocalActor>,
    principal: Option<&str>,
) {
    record(|| AuthzTrace::Denied {
        reason: reason.to_owned(),
        principal: actor
            .map(|caller| caller.user_id.clone())
            .or_else(|| principal.map(str::to_owned)),
        roles: actor.map_or_default(|caller| caller.roles.clone()),
    });
}

struct PolicyGuard(Option<Vec<AuthzTrace>>);

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        POLICY.with(|slot| {
            let _previous = slot.replace(self.0.take());
        });
    }
}

#[derive(Debug, Default)]
struct Trace(Mutex<ActionDecisionTrace>);

impl DecisionObserver for Trace {
    fn precondition(&self, index: usize, satisfied: bool) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .preconditions
            .push(PreconditionTrace { index, satisfied });
    }

    fn lifecycle(&self, transition: LifecycleTrace) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .lifecycle
            .push(transition);
    }

    fn law(&self, law: LawTrace) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .laws
            .push(law);
    }

    fn written_type(&self, object_type: &str, without_laws: bool) {
        let mut trace = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        trace.written_types.insert(object_type.to_owned());
        if without_laws {
            trace
                .laws_absent_for_written_types
                .insert(object_type.to_owned());
        }
    }

    fn immutable_refusal(&self, object_type: &str, state: Option<(&str, &str)>) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .immutable_refusals
            .push(ImmutableRefusalTrace {
                object_type: object_type.to_owned(),
                lifecycle: state.map(|(lifecycle, _)| lifecycle.to_owned()),
                state: state.map(|(_, state)| state.to_owned()),
            });
    }

    fn approval(&self, approval: ApprovalTrace) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .approval = approval;
    }
}

pub(super) fn capture<T>(run: impl FnOnce() -> T) -> (T, serde_json::Value) {
    let _guard = PolicyGuard(POLICY.with(|slot| slot.replace(Some(Vec::new()))));
    let observer = Arc::new(Trace::default());
    let shared: Arc<dyn DecisionObserver + Send> = Arc::<Trace>::clone(&observer);
    let result = norn_cell::action_observer::with_observer(shared, run);
    let policy = POLICY.with(RefCell::take).unwrap_or_default();
    let decision = observer
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (
        result,
        serde_json::json!({"authorization":policy,"decision":&*decision}),
    )
}
